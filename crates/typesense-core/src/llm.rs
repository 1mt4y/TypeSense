//! Local LLM provider for Mode 2, behind the `llm` cargo feature.
//!
//! This implements [`AiProvider`] with a small quantized GGUF model via
//! `llama-cpp-2`. It is **feature-gated and not built by default** so the core
//! product has no C++ toolchain dependency and always compiles on CI. Enable it
//! with `--features llm` on a machine that has the llama.cpp build prerequisites.
//!
//! Because the exact `llama-cpp-2` API surface moves between releases, treat the
//! body of [`LlamaProvider::refine`] as the integration point to adjust for your
//! pinned version; the important, provider-agnostic pieces (prompt format, the
//! async worker, the buffer-generation safety guard, the single-word extraction)
//! live in `ai.rs` and are unit-tested.

use std::sync::Mutex;

use tracing::{debug, warn};

use crate::ai::{build_prompt, extract_word, AiProvider, AiRefinement, AiRequest};

/// A local llama.cpp-backed refiner.
pub struct LlamaProvider {
    // The model/context are guarded by a Mutex: the AiWorker calls `refine`
    // from a single background thread, but llama contexts are not `Sync`.
    inner: Mutex<LlamaInner>,
    max_tokens: usize,
}

struct LlamaInner {
    // Fields hold the loaded model + context. Types depend on the llama-cpp-2
    // version; kept opaque here to avoid pinning to a moving API.
    backend: llama_cpp_2::llama_backend::LlamaBackend,
    model: llama_cpp_2::model::LlamaModel,
}

impl LlamaProvider {
    /// Load a GGUF model from `model_path`. Returns an error if the file is
    /// missing or fails to load.
    pub fn load(model_path: &str, max_tokens: usize) -> anyhow::Result<LlamaProvider> {
        use llama_cpp_2::llama_backend::LlamaBackend;
        use llama_cpp_2::model::params::LlamaModelParams;
        use llama_cpp_2::model::LlamaModel;

        let backend = LlamaBackend::init()?;
        let params = LlamaModelParams::default(); // CPU by default; set n_gpu_layers to offload
        let model = LlamaModel::load_from_file(&backend, model_path, &params)?;
        debug!("loaded local model from {model_path}");
        Ok(LlamaProvider {
            inner: Mutex::new(LlamaInner { backend, model }),
            max_tokens: max_tokens.max(1),
        })
    }

    /// Run the model on `prompt`, returning the raw generated text. The details
    /// (context creation, batching, sampling, decode loop) are the parts to
    /// align with the installed `llama-cpp-2` version.
    fn generate(&self, prompt: &str) -> anyhow::Result<String> {
        use llama_cpp_2::context::params::LlamaContextParams;
        use llama_cpp_2::llama_batch::LlamaBatch;
        use llama_cpp_2::model::{AddBos, Special};

        let guard = self.inner.lock().expect("llama mutex poisoned");
        let ctx_params = LlamaContextParams::default();
        let mut ctx = guard
            .model
            .new_context(&guard.backend, ctx_params)?;

        let tokens = guard.model.str_to_token(prompt, AddBos::Always)?;
        let mut batch = LlamaBatch::new(tokens.len().max(self.max_tokens) + 8, 1);
        let last = tokens.len() as i32 - 1;
        for (i, tok) in tokens.iter().enumerate() {
            batch.add(*tok, i as i32, &[0], i as i32 == last)?;
        }
        ctx.decode(&mut batch)?;

        let mut out = String::new();
        let mut n_cur = batch.n_tokens();
        for _ in 0..self.max_tokens {
            let candidates = ctx.candidates_ith(batch.n_tokens() - 1);
            let token = ctx.sample_token_greedy(candidates);
            if guard.model.is_eog_token(token) {
                break;
            }
            let piece = guard.model.token_to_str(token, Special::Tokenize)?;
            // Stop at the first newline — we only want the single word/line.
            if piece.contains('\n') {
                out.push_str(piece.split('\n').next().unwrap_or(""));
                break;
            }
            out.push_str(&piece);
            batch.clear();
            batch.add(token, n_cur, &[0], true)?;
            n_cur += 1;
            ctx.decode(&mut batch)?;
        }
        Ok(out)
    }
}

impl AiProvider for LlamaProvider {
    fn refine(&self, req: &AiRequest) -> Option<AiRefinement> {
        let prompt = build_prompt(req);
        match self.generate(&prompt) {
            Ok(raw) => extract_word(&raw).map(|corrected| AiRefinement {
                corrected,
                confidence: 0.75,
            }),
            Err(e) => {
                warn!("llm refine failed: {e}");
                None
            }
        }
    }
}

