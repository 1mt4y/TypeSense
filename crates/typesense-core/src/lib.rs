//! # typesense-core
//!
//! Platform-independent orchestration: it turns a stream of high-level
//! [`InputEvent`]s (produced by the Windows layer from raw keystrokes) into
//! [`Action`]s (backspace + insert instructions the Windows layer executes via
//! `SendInput`). It owns the [`ShadowBuffer`], the correction [`Engine`], the
//! [`Config`], the learning store, and runtime [`Stats`].
//!
//! Keeping this crate OS-free means the entire decision logic — when to correct,
//! how to handle undo/reject, buffer invalidation, per-app suppression — is unit
//! tested without a Windows box (see the tests at the bottom).

mod ai;
mod buffer;
mod config;
mod stats;
mod store;

pub use ai::{build_prompt, AiJob, AiProvider, AiRefinement, AiRequest, AiWorker, NoopProvider};
pub use buffer::ShadowBuffer;
pub use config::{Advanced, Ai, Apps, Config, Correction, General};
pub use stats::{Stats, StatsSnapshot};
pub use store::{load as load_personalization, save as save_personalization};
pub use typesense_engine::{Correction as EngineCorrection, Engine, Personalization, Source};

#[cfg(feature = "llm")]
mod llm;
#[cfg(feature = "llm")]
pub use llm::LlamaProvider;

use std::collections::HashMap;
use std::time::Instant;

use thiserror::Error;

/// Errors from configuration/persistence.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// High-level input events, produced by the platform layer from raw keystrokes.
/// Keeping this abstract lets `core` be tested without Windows.
#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    /// A printable word character (letter, apostrophe, hyphen, digit).
    Char(char),
    /// Backspace/Delete of one character.
    Backspace,
    /// A delimiter that ends a word and may trigger a correction. The `char` is
    /// re-emitted after any correction (space, `.`, `,`, `\n` for Enter, …).
    WordBreak(char),
    /// Caret moved by arrows/Home/End/PageUp-Down/mouse — buffer is stale.
    Navigation,
    /// A modifier chord (Ctrl/Alt/Win + key) — treated as a command, buffer stale.
    Chord,
    /// Focus or foreground window changed — buffer is stale.
    FocusChanged,
}

/// What the platform layer should do in response to an event.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// Number of Backspace keystrokes to emit first (deletes the original word).
    pub backspaces: usize,
    /// Text to type afterwards (corrected word + the re-emitted delimiter).
    pub insert: String,
    /// Whether to swallow (block) the triggering key, since we re-emit it.
    pub swallow: bool,
}

/// A correction that can be reverted if the user immediately presses Backspace.
#[derive(Debug, Clone)]
struct Rejectable {
    original: String,
    corrected: String,
    delim: char,
}

/// Adopt an unknown word after it has been typed this many times.
const LEARN_THRESHOLD: u32 = 3;

/// The orchestrator. One per running daemon.
pub struct Controller {
    engine: Engine,
    buffer: ShadowBuffer,
    config: Config,
    stats: Stats,
    /// Present only in the brief window right after a correction.
    just_corrected: Option<Rejectable>,
    /// Runtime enable toggle (tray), initialized from config.
    runtime_enabled: bool,
    /// Set by the platform layer when the focused control is a password field.
    secure_field: bool,
    /// Foreground executable name (e.g. `discord.exe`), for per-app rules.
    active_app: Option<String>,
    /// Counts of repeatedly-typed unknown words, for the frequency learner.
    unknown_counts: HashMap<String, u32>,
    /// Set when personalization changed and should be persisted.
    perso_dirty: bool,
    /// Monotonic buffer generation; bumped on any state change that would make a
    /// pending async AI refinement stale (nav/focus/backspace/correction).
    generation: u64,
    /// A Mode-2 job produced by the last uncertain correction, awaiting submit.
    pending_ai: Option<AiJob>,
}

impl Controller {
    /// Build a controller from a config and personalization overlay.
    pub fn new(config: Config, perso: Personalization) -> Controller {
        let mut engine = Engine::new();
        engine.set_config(config.to_engine_config());
        engine.set_personalization(perso);
        let runtime_enabled = config.general.enabled;
        Controller {
            engine,
            buffer: ShadowBuffer::new(),
            config,
            stats: Stats::new(),
            just_corrected: None,
            runtime_enabled,
            secure_field: false,
            active_app: None,
            unknown_counts: HashMap::new(),
            perso_dirty: false,
            generation: 0,
            pending_ai: None,
        }
    }

    fn bump_gen(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Take the pending Mode-2 job (if the last correction was uncertain and AI
    /// is enabled) so the caller can submit it to an [`AiWorker`].
    pub fn take_pending_ai(&mut self) -> Option<AiJob> {
        self.pending_ai.take()
    }

    /// Apply an async refinement as a silent second correction — but only if it
    /// is still safe: the buffer generation matches the job, the corrected word
    /// is still the last committed word, and the user hasn't started the next
    /// one. Returns an [`Action`] to inject, or `None` if the result is stale.
    pub fn apply_ai(&mut self, job: AiJob, refinement: AiRefinement) -> Option<Action> {
        if job.generation != self.generation {
            return None; // something changed since we submitted
        }
        if !self.buffer.current_word().is_empty() {
            return None; // user already started the next word
        }
        if self.buffer.prev_word() != Some(job.request.applied.as_str()) {
            return None; // the corrected word is no longer where we left it
        }
        if refinement.corrected == job.request.applied {
            return None; // model agreed with Mode 1
        }
        self.stats.record_ai();
        self.buffer.replace_last_committed(&refinement.corrected);
        self.bump_gen();
        Some(Action {
            backspaces: job.request.applied.chars().count() + 1, // word + delimiter
            insert: format!("{}{}", refinement.corrected, job.delim),
            swallow: false, // nothing to swallow; this is a spontaneous redo
        })
    }

    /// Merge an additional runtime lexicon (e.g. Lexique 3.83) into the engine.
    pub fn extend_lexicon_tsv(&mut self, tsv: &str) {
        self.engine.extend_lexicon_tsv(tsv);
    }

    // --- runtime state the platform/UI can poke ---

    pub fn set_enabled(&mut self, on: bool) {
        self.runtime_enabled = on;
    }
    pub fn is_enabled(&self) -> bool {
        self.runtime_enabled
    }
    pub fn set_secure_field(&mut self, secure: bool) {
        self.secure_field = secure;
    }
    pub fn set_active_app(&mut self, exe: Option<String>) {
        if self.active_app != exe {
            self.active_app = exe;
            self.buffer.reset(); // new app → stale caret
            self.bump_gen();
        }
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn stats(&self) -> StatsSnapshot {
        self.stats.snapshot()
    }
    pub fn engine(&self) -> &Engine {
        &self.engine
    }
    pub fn engine_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }
    pub fn personalization(&self) -> &Personalization {
        self.engine.personalization()
    }

    /// Apply a new configuration (e.g. after the settings UI edits it).
    pub fn apply_config(&mut self, config: Config) {
        self.engine.set_config(config.to_engine_config());
        self.runtime_enabled = config.general.enabled;
        self.config = config;
    }

    /// True and clears the flag if personalization needs saving.
    pub fn take_perso_dirty(&mut self) -> bool {
        std::mem::take(&mut self.perso_dirty)
    }

    /// Whether corrections should currently run (enabled, right language, not a
    /// secure field, app not ignored).
    fn corrections_active(&self) -> bool {
        self.runtime_enabled
            && self.config.general.enabled
            && self.config.general.language == "fr"
            && !self.secure_field
            && !self
                .active_app
                .as_deref()
                .map(|a| self.config.is_app_ignored(a))
                .unwrap_or(false)
    }

    /// Feed one input event; returns an [`Action`] to perform, or `None`.
    pub fn on_event(&mut self, ev: InputEvent) -> Option<Action> {
        // Reject-on-backspace: consult the pending window *before* clearing it.
        if ev == InputEvent::Backspace {
            if let Some(r) = self.just_corrected.take() {
                if self.config.correction.undo_reverts_and_learns {
                    return Some(self.revert(r));
                }
            }
            self.buffer.backspace();
            self.bump_gen();
            return None;
        }

        // Any other event closes the reject window.
        self.just_corrected = None;

        match ev {
            InputEvent::Char(c) => {
                self.stats.record_keystroke();
                self.buffer.push_char(c);
                None
            }
            InputEvent::Navigation | InputEvent::Chord | InputEvent::FocusChanged => {
                self.buffer.reset();
                self.bump_gen();
                None
            }
            InputEvent::WordBreak(delim) => self.on_word_break(delim),
            InputEvent::Backspace => unreachable!("handled above"),
        }
    }

    fn on_word_break(&mut self, delim: char) -> Option<Action> {
        self.stats.record_keystroke();
        let word = self.buffer.current_word().to_string();
        let newline = matches!(delim, '\n' | '\r');

        if word.is_empty() {
            self.buffer.commit_word();
            if newline {
                self.buffer.reset();
            }
            return None;
        }

        if !self.corrections_active() {
            self.commit_and_maybe_learn(&word, newline);
            return None;
        }

        let prev = self.buffer.prev_word().map(str::to_string);
        let t0 = Instant::now();
        let result = self.engine.correct(&word, prev.as_deref());
        let dt = t0.elapsed();

        match result {
            Some(corr) if corr.corrected != word => {
                self.stats.record_correction(dt);
                let backspaces = word.chars().count();
                let insert = format!("{}{}", corr.corrected, delim);
                // Context (words before the one we just corrected) for Mode 2.
                let prev_words: Vec<String> = self.buffer.recent(3).to_vec();
                self.buffer.set_current(&corr.corrected);
                self.buffer.commit_word();
                self.bump_gen();
                // Queue an async AI refinement when Mode 1 is unsure and AI is on.
                if corr.needs_ai && self.config.ai.enabled {
                    self.pending_ai = Some(AiJob {
                        generation: self.generation,
                        delim,
                        request: AiRequest {
                            original: word.clone(),
                            applied: corr.corrected.clone(),
                            prev_words,
                        },
                    });
                }
                self.just_corrected = Some(Rejectable {
                    original: word,
                    corrected: corr.corrected,
                    delim,
                });
                if newline {
                    self.buffer.reset();
                    self.bump_gen();
                }
                Some(Action {
                    backspaces,
                    insert,
                    swallow: true,
                })
            }
            _ => {
                self.commit_and_maybe_learn(&word, newline);
                None
            }
        }
    }

    /// Commit a word that wasn't corrected, and adopt it if it's an unknown word
    /// the user keeps typing.
    fn commit_and_maybe_learn(&mut self, word: &str, newline: bool) {
        let lower = word.to_lowercase();
        // Only track "wordy" tokens the engine doesn't already know.
        if word.chars().all(|c| c.is_alphabetic())
            && word.chars().count() >= 3
            && !self.engine.knows(word)
        {
            let n = self.unknown_counts.entry(lower.clone()).or_insert(0);
            *n += 1;
            if *n >= LEARN_THRESHOLD {
                self.engine.personalization_mut().learn(&lower, 1.0);
                self.unknown_counts.remove(&lower);
                self.perso_dirty = true;
            }
        }
        self.buffer.commit_word();
        if newline {
            self.buffer.reset();
        }
    }

    /// Build the revert action for a rejected correction and learn the rejection.
    fn revert(&mut self, r: Rejectable) -> Action {
        self.engine
            .personalization_mut()
            .block(&r.original.to_lowercase());
        self.perso_dirty = true;
        self.stats.record_rejection();
        self.buffer.replace_last_committed(&r.original);
        self.bump_gen();
        Action {
            backspaces: r.corrected.chars().count() + 1, // corrected word + delimiter
            insert: format!("{}{}", r.original, r.delim),
            swallow: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller() -> Controller {
        Controller::new(Config::default(), Personalization::new())
    }

    /// Type a word then a delimiter; return the resulting action, if any.
    fn type_and_break(c: &mut Controller, word: &str, delim: char) -> Option<Action> {
        for ch in word.chars() {
            assert!(c.on_event(InputEvent::Char(ch)).is_none());
        }
        c.on_event(InputEvent::WordBreak(delim))
    }

    #[test]
    fn corrects_on_space() {
        let mut c = controller();
        let a = type_and_break(&mut c, "ca", ' ').expect("should correct");
        assert_eq!(a.backspaces, 2);
        assert_eq!(a.insert, "ça ");
        assert!(a.swallow);
    }

    #[test]
    fn no_action_for_valid_word() {
        let mut c = controller();
        assert!(type_and_break(&mut c, "bonjour", ' ').is_none());
    }

    #[test]
    fn context_flows_from_history() {
        let mut c = controller();
        // "je suis alle " → allé (context "suis")
        assert!(type_and_break(&mut c, "je", ' ').is_none());
        assert!(type_and_break(&mut c, "suis", ' ').is_none());
        let a = type_and_break(&mut c, "alle", ' ').expect("should correct");
        assert_eq!(a.insert, "allé ");
    }

    #[test]
    fn corrects_on_enter_for_send() {
        let mut c = controller();
        let a = type_and_break(&mut c, "cest", '\n').expect("should correct on Enter");
        assert_eq!(a.insert, "c'est\n");
    }

    #[test]
    fn undo_reverts_and_blocks() {
        let mut c = controller();
        let a = type_and_break(&mut c, "ca", ' ').unwrap();
        assert_eq!(a.insert, "ça ");
        // immediate backspace = reject
        let revert = c.on_event(InputEvent::Backspace).expect("revert action");
        assert_eq!(revert.insert, "ca ");
        assert_eq!(revert.backspaces, "ça".chars().count() + 1);
        assert!(c.take_perso_dirty());
        // now "ca" is blocked → typing it again is left alone
        assert!(type_and_break(&mut c, "ca", ' ').is_none());
    }

    #[test]
    fn backspace_without_correction_is_passthrough() {
        let mut c = controller();
        for ch in "cat".chars() {
            c.on_event(InputEvent::Char(ch));
        }
        assert!(c.on_event(InputEvent::Backspace).is_none());
        // buffer now "ca"; a space should still correct to "ça"
        let a = c.on_event(InputEvent::WordBreak(' ')).unwrap();
        assert_eq!(a.insert, "ça ");
    }

    #[test]
    fn disabled_does_not_correct() {
        let mut c = controller();
        c.set_enabled(false);
        assert!(type_and_break(&mut c, "ca", ' ').is_none());
    }

    #[test]
    fn secure_field_suppresses() {
        let mut c = controller();
        c.set_secure_field(true);
        assert!(type_and_break(&mut c, "ca", ' ').is_none());
    }

    #[test]
    fn ignored_app_suppresses() {
        let mut cfg = Config::default();
        cfg.apps.ignored.push("game.exe".into());
        let mut c = Controller::new(cfg, Personalization::new());
        c.set_active_app(Some("Game.exe".into()));
        assert!(type_and_break(&mut c, "ca", ' ').is_none());
    }

    #[test]
    fn navigation_invalidates_buffer() {
        let mut c = controller();
        for ch in "ca".chars() {
            c.on_event(InputEvent::Char(ch));
        }
        c.on_event(InputEvent::Navigation); // caret moved; buffer reset
                                            // Space now sees an empty word → no correction.
        assert!(c.on_event(InputEvent::WordBreak(' ')).is_none());
    }

    #[test]
    fn frequency_learner_adopts_repeated_unknown() {
        let mut c = controller();
        for _ in 0..LEARN_THRESHOLD {
            type_and_break(&mut c, "kubernetes", ' ');
        }
        assert!(c.take_perso_dirty());
        assert!(c.engine().knows("kubernetes"));
    }

    // --- Mode 2 (async AI) seam ---

    fn ai_controller() -> Controller {
        let mut cfg = Config::default();
        cfg.ai.enabled = true;
        Controller::new(cfg, Personalization::new())
    }

    #[test]
    fn uncertain_correction_queues_ai_job() {
        let mut c = ai_controller();
        // "cote" with no context is corrected to "côté" but flagged needs_ai.
        let a = type_and_break(&mut c, "cote", ' ').expect("mode-1 correction");
        assert_eq!(a.insert, "côté ");
        let job = c.take_pending_ai().expect("an AI job should be queued");
        assert_eq!(job.request.applied, "côté");
        assert_eq!(job.request.original, "cote");
    }

    #[test]
    fn ai_refinement_applies_when_state_unchanged() {
        let mut c = ai_controller();
        type_and_break(&mut c, "cote", ' ').unwrap();
        let job = c.take_pending_ai().unwrap();
        let refinement = AiRefinement {
            corrected: "côte".into(),
            confidence: 0.9,
        };
        let redo = c.apply_ai(job, refinement).expect("should re-correct");
        assert_eq!(redo.insert, "côte ");
        assert_eq!(redo.backspaces, "côté".chars().count() + 1);
    }

    #[test]
    fn stale_ai_refinement_is_dropped_after_navigation() {
        let mut c = ai_controller();
        type_and_break(&mut c, "cote", ' ').unwrap();
        let job = c.take_pending_ai().unwrap();
        // User moves the caret before the model answers → job is stale.
        c.on_event(InputEvent::Navigation);
        let refinement = AiRefinement {
            corrected: "côte".into(),
            confidence: 0.9,
        };
        assert!(c.apply_ai(job, refinement).is_none());
    }

    #[test]
    fn stale_ai_refinement_dropped_after_typing_next_word() {
        let mut c = ai_controller();
        type_and_break(&mut c, "cote", ' ').unwrap();
        let job = c.take_pending_ai().unwrap();
        c.on_event(InputEvent::Char('x')); // started the next word
        let refinement = AiRefinement {
            corrected: "côte".into(),
            confidence: 0.9,
        };
        assert!(c.apply_ai(job, refinement).is_none());
    }

    #[test]
    fn no_ai_job_when_ai_disabled() {
        let mut c = controller(); // ai disabled by default
        type_and_break(&mut c, "cote", ' ');
        assert!(c.take_pending_ai().is_none());
    }

    #[test]
    fn stats_accumulate() {
        let mut c = controller();
        type_and_break(&mut c, "ca", ' ');
        type_and_break(&mut c, "ete", ' ');
        let s = c.stats();
        assert_eq!(s.corrections, 2);
        assert!(s.keystrokes >= 4);
    }
}
