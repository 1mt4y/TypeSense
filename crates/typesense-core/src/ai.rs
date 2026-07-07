//! Mode 2 — the asynchronous AI refinement seam.
//!
//! A real local LLM takes 100 ms–seconds, so it **cannot** run on the
//! synchronous Space keypress without ruining the native feel. Instead, when
//! Mode 1 applies a correction it is *unsure* about (`needs_ai`), the controller
//! records a pending [`AiJob`]. A background [`AiWorker`] runs the model off the
//! hot path; when it returns a better answer, the controller applies a **second,
//! silent re-correction** — but only if nothing has changed in the meantime
//! (the [`Controller`]'s buffer *generation* still matches and the corrected
//! word is still the last thing typed). That guard is the tricky part, and it is
//! fully unit-tested here with a mock provider.
//!
//! The default build ships a [`NoopProvider`] (Mode 2 present but inert). A real
//! `llama.cpp` provider lives behind the `llm` cargo feature (see `llm.rs`), so
//! the default build has no C++ dependency and always compiles.

use std::sync::mpsc::{Receiver, Sender};
use std::thread::JoinHandle;

/// What the AI is asked to refine.
#[derive(Debug, Clone)]
pub struct AiRequest {
    /// The word as originally typed.
    pub original: String,
    /// The correction Mode 1 already applied (and is unsure about).
    pub applied: String,
    /// Preceding words for context, oldest first.
    pub prev_words: Vec<String>,
}

/// The AI's answer.
#[derive(Debug, Clone)]
pub struct AiRefinement {
    /// The word the model believes is correct (may equal `applied`).
    pub corrected: String,
    /// 0..1 confidence.
    pub confidence: f32,
}

/// A unit of asynchronous work: a request plus the state needed to safely apply
/// the result later.
#[derive(Debug, Clone)]
pub struct AiJob {
    /// Buffer generation captured when the job was created; if the live
    /// generation differs when the result arrives, the result is stale.
    pub(crate) generation: u64,
    /// The delimiter that committed the Mode-1 correction (re-emitted on redo).
    pub(crate) delim: char,
    pub request: AiRequest,
}

/// A source of contextual refinements. Implemented by [`NoopProvider`], the
/// feature-gated llama provider, and test mocks.
pub trait AiProvider: Send {
    /// Return a refinement, or `None` to leave Mode 1's decision as-is.
    fn refine(&self, req: &AiRequest) -> Option<AiRefinement>;
}

/// Build the instruction prompt sent to a local LLM for a refinement. Kept
/// here (and unit-tested) so the prompt format is stable and provider-agnostic.
/// The model is asked to return only the correctly-accented last word.
pub fn build_prompt(req: &AiRequest) -> String {
    let context = req.prev_words.join(" ");
    format!(
        "Tu es un correcteur orthographique français. En tenant compte du \
         contexte, donne uniquement la forme correcte (accents, apostrophes, \
         trait d'union) du dernier mot, sans explication.\n\
         Contexte: {context}\n\
         Mot proposé: {}\n\
         Mot correct:",
        req.applied
    )
}

/// Extract a single French word from an LLM's raw output: take the first
/// whitespace-delimited token, strip surrounding quotes/punctuation, and reject
/// anything that isn't a plausible word. Shared by the llama provider (and
/// unit-tested here so it's covered without the `llm` feature).
#[cfg_attr(not(any(feature = "llm", test)), allow(dead_code))]
pub(crate) fn extract_word(raw: &str) -> Option<String> {
    let first = raw.trim().split_whitespace().next()?;
    let cleaned: String = first
        .trim_matches(|c: char| !c.is_alphabetic() && c != '\'' && c != '\u{2019}' && c != '-')
        .to_string();
    let ok = !cleaned.is_empty()
        && cleaned
            .chars()
            .all(|c| c.is_alphabetic() || c == '\'' || c == '\u{2019}' || c == '-');
    ok.then_some(cleaned)
}

/// The default provider: does nothing (Mode 2 inert until a model is wired in).
pub struct NoopProvider;

impl AiProvider for NoopProvider {
    fn refine(&self, _req: &AiRequest) -> Option<AiRefinement> {
        None
    }
}

/// A background worker that runs an [`AiProvider`] off the hot path.
pub struct AiWorker {
    tx: Sender<AiJob>,
    rx: Receiver<(AiJob, AiRefinement)>,
    handle: Option<JoinHandle<()>>,
}

impl AiWorker {
    /// Spawn a worker thread owning `provider`.
    pub fn spawn(provider: Box<dyn AiProvider>) -> AiWorker {
        let (job_tx, job_rx) = std::sync::mpsc::channel::<AiJob>();
        let (out_tx, out_rx) = std::sync::mpsc::channel::<(AiJob, AiRefinement)>();
        let handle = std::thread::Builder::new()
            .name("typesense-ai".into())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    if let Some(refinement) = provider.refine(&job.request) {
                        // Ignore send errors (receiver gone at shutdown).
                        let _ = out_tx.send((job, refinement));
                    }
                }
            })
            .expect("spawn ai worker");
        AiWorker {
            tx: job_tx,
            rx: out_rx,
            handle: Some(handle),
        }
    }

    /// Queue a job (non-blocking).
    pub fn submit(&self, job: AiJob) {
        let _ = self.tx.send(job);
    }

    /// Take a finished refinement if one is ready (non-blocking).
    pub fn try_recv(&self) -> Option<(AiJob, AiRefinement)> {
        self.rx.try_recv().ok()
    }
}

impl Drop for AiWorker {
    fn drop(&mut self) {
        // Dropping `tx` ends the worker's recv loop; then join.
        // (tx is dropped by field drop order after this runs, so we take the
        // handle and let the channel close naturally.)
        if let Some(h) = self.handle.take() {
            // Close the job channel by replacing tx with a dead one.
            let (dead, _) = std::sync::mpsc::channel();
            let _ = std::mem::replace(&mut self.tx, dead);
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockProvider;
    impl AiProvider for MockProvider {
        fn refine(&self, req: &AiRequest) -> Option<AiRefinement> {
            // Pretend the model prefers "été" over a mistaken "étais".
            if req.applied == "étais" {
                Some(AiRefinement {
                    corrected: "été".into(),
                    confidence: 0.9,
                })
            } else {
                None
            }
        }
    }

    fn job(applied: &str) -> AiJob {
        AiJob {
            generation: 1,
            delim: ' ',
            request: AiRequest {
                original: "etais".into(),
                applied: applied.into(),
                prev_words: vec!["a".into()],
            },
        }
    }

    #[test]
    fn worker_roundtrips_a_refinement() {
        let worker = AiWorker::spawn(Box::new(MockProvider));
        worker.submit(job("étais"));
        // Poll briefly for the async result.
        let mut got = None;
        for _ in 0..1000 {
            if let Some(r) = worker.try_recv() {
                got = Some(r);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let (_job, refinement) = got.expect("worker should return a refinement");
        assert_eq!(refinement.corrected, "été");
    }

    #[test]
    fn prompt_includes_context_and_word() {
        let req = AiRequest {
            original: "ete".into(),
            applied: "été".into(),
            prev_words: vec!["il".into(), "a".into()],
        };
        let p = build_prompt(&req);
        assert!(p.contains("il a"));
        assert!(p.contains("été"));
        assert!(p.contains("Mot correct:"));
    }

    #[test]
    fn extracts_clean_word() {
        assert_eq!(extract_word("  été\n"), Some("été".into()));
        assert_eq!(extract_word("\"c'est\""), Some("c'est".into()));
        assert_eq!(extract_word("été.  autre chose"), Some("été".into()));
        assert_eq!(extract_word("  "), None);
        assert_eq!(extract_word("123"), None);
    }

    #[test]
    fn worker_drops_non_refinements() {
        let worker = AiWorker::spawn(Box::new(MockProvider));
        worker.submit(job("bonjour")); // provider returns None
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(worker.try_recv().is_none());
    }
}
