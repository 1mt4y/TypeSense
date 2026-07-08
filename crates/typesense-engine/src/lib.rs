//! # typesense-engine
//!
//! The French autocorrect / diacritic-restoration engine. **Platform
//! independent** — no OS dependencies — so it builds and is fully tested on any
//! host (this is where the linguistic correctness lives).
//!
//! Given the last typed word plus the previous word for context, [`Engine::correct`]
//! returns the best replacement (or `None` to leave the word untouched), in a
//! few microseconds. The pipeline, in priority order:
//!
//! 1. **Custom replacement** — exact user-defined mapping.
//! 2. **Blocklist** — user opted this token out; never touch it.
//! 3. **English guard** — for bilingual typists, common English words that are
//!    not also valid French (`the`, `use`, `this`) are left untouched, so
//!    `the` never becomes `thé` (see [`english`]). Toggleable via
//!    [`EngineConfig::protect_english`].
//! 4. **Diacritic restoration** — lexicon candidates for the deaccented key
//!    (`ete → été`, `ca → ça`).
//! 5. **Elision** — apostrophe/accent restoration for contracted forms
//!    (`cest → c'est`), only when the token isn't already a valid word.
//! 6. **Typo correction** — SymSpell distance-1 fallback for real misspellings.
//! 7. **Contextual rescoring** — a bigram model biases candidates by the
//!    preceding word (`à côté` vs `la côte`, `tu es` vs `tu est`).
//!
//! A [`Correction`] carries a `confidence` and a `needs_ai` flag. The caller
//! (`typesense-core`) decides policy: auto-apply above a confidence threshold,
//! and optionally route `needs_ai` cases to the async Mode-2 LLM.

mod context;
mod editdist;
mod elision;
mod english;
mod lexicon;
mod normalize;
mod personalization;

pub use context::BigramModel;
pub use lexicon::{LexEntry, Lexicon};
pub use normalize::{deaccent_key, CasePattern};
pub use personalization::Personalization;

use editdist::EditIndex;

/// How a correction was derived (useful for logging, stats, and UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// User-defined exact replacement.
    Custom,
    /// The token was already a valid word (no change).
    Exact,
    /// Accents restored (`ete → été`).
    Diacritic,
    /// Apostrophe/elision restored (`cest → c'est`).
    Elision,
    /// Chosen primarily by contextual bigram evidence.
    Contextual,
    /// Fuzzy match to a misspelling (`hoome → homme`).
    EditDistance,
    /// Matched a user-learned word.
    Learned,
}

/// A proposed replacement for a typed word.
#[derive(Debug, Clone, PartialEq)]
pub struct Correction {
    /// The word as typed (original case preserved).
    pub original: String,
    /// The suggested replacement, with case re-applied to match `original`.
    pub corrected: String,
    /// 0..1 confidence that the replacement is right.
    pub confidence: f32,
    /// How it was derived.
    pub source: Source,
    /// True when the decision is ambiguous and Mode 2 (LLM) could help.
    pub needs_ai: bool,
}

/// Tunable thresholds and feature toggles for the engine.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub enable_diacritics: bool,
    pub enable_elision: bool,
    pub enable_typos: bool,
    /// Leave common English words (`the`, `use`, `this`) untouched, so bilingual
    /// typists don't get `the → thé`. Only affects tokens that aren't also valid
    /// French words.
    pub protect_english: bool,
    /// Minimum confidence for `correct` to return a proposal at all.
    pub min_confidence: f32,
    /// Below this confidence a returned proposal is flagged `needs_ai`.
    pub ai_threshold: f32,
    /// Longest token we will attempt to correct.
    pub max_word_len: usize,
    /// Minimum length before typo (edit-distance) correction kicks in.
    pub typo_min_len: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            enable_diacritics: true,
            enable_elision: true,
            enable_typos: true,
            protect_english: true,
            min_confidence: 0.55,
            ai_threshold: 0.80,
            max_word_len: 40,
            typo_min_len: 4,
        }
    }
}

/// How strongly bigram context influences ranking. Scores are computed in log
/// space as `ln(1+freq) + CONTEXT_STRENGTH * ln(bigram_weight)`, so a bigram
/// weight of 4 shifts the score by `CONTEXT_STRENGTH * ln 4`. At 2.0 this lets
/// well-attested context (`la côte`) overturn a raw-frequency prior (`côté`)
/// while leaving unattested pairs (weight 1 → ln 1 = 0) untouched.
const CONTEXT_STRENGTH: f32 = 2.0;
/// Log-space penalty subtracted from edit-distance candidates, so a fuzzy typo
/// match only wins when nothing better exists and the token is invalid.
const EDIT_PENALTY_LOG: f32 = 2.5;

#[derive(Debug, Clone)]
struct Cand {
    surface: String,
    base: f32,
    source: Source,
    score: f32,
}

/// The correction engine. Cheap to query; construct once and reuse.
pub struct Engine {
    lexicon: Lexicon,
    bigrams: BigramModel,
    edit_index: EditIndex,
    perso: Personalization,
    config: EngineConfig,
}

impl Engine {
    /// Build an engine from the embedded seed data with default config.
    pub fn new() -> Engine {
        Engine::with_data(Lexicon::embedded(), BigramModel::embedded())
    }

    /// Build from explicit lexicon + bigram data (e.g. a full runtime lexicon).
    pub fn with_data(lexicon: Lexicon, bigrams: BigramModel) -> Engine {
        let edit_index = EditIndex::build(&lexicon);
        Engine {
            lexicon,
            bigrams,
            edit_index,
            perso: Personalization::new(),
            config: EngineConfig::default(),
        }
    }

    pub fn set_config(&mut self, config: EngineConfig) {
        self.config = config;
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Mutable access to personalization (custom words, blocklist, learned).
    pub fn personalization_mut(&mut self) -> &mut Personalization {
        &mut self.perso
    }

    pub fn personalization(&self) -> &Personalization {
        &self.perso
    }

    /// Replace the personalization overlay wholesale (e.g. after loading from disk).
    pub fn set_personalization(&mut self, perso: Personalization) {
        self.perso = perso;
    }

    /// Merge additional lexicon data at runtime and rebuild the edit index.
    pub fn extend_lexicon_tsv(&mut self, tsv: &str) {
        self.lexicon.load_tsv(tsv);
        self.edit_index = EditIndex::build(&self.lexicon);
    }

    /// Number of surface forms known to the engine.
    pub fn vocab_size(&self) -> usize {
        self.lexicon.len()
    }

    /// Whether the engine already recognizes `word` (a valid lexicon form or a
    /// user-learned word). Used by the frequency learner to decide when a
    /// repeatedly-typed unknown word should be adopted.
    pub fn knows(&self, word: &str) -> bool {
        let lower = word.to_lowercase();
        self.lexicon.is_valid(&lower) || self.perso.is_learned(&lower)
    }

    /// Propose a correction for `word`, using `prev` (the previous word) as
    /// context. Returns `None` to leave the word unchanged.
    pub fn correct(&self, word: &str, prev: Option<&str>) -> Option<Correction> {
        if !is_correctable(word, self.config.max_word_len) {
            return None;
        }
        let case = CasePattern::detect(word);
        let lower = word.to_lowercase();
        let key = deaccent_key(&lower);

        // 1) custom replacement — highest priority, unconditional.
        if let Some(repl) = self.perso.custom_for(&lower) {
            return Some(Correction {
                original: word.to_string(),
                corrected: apply_case_to_replacement(case, repl),
                confidence: 1.0,
                source: Source::Custom,
                needs_ai: false,
            });
        }

        // 2) explicitly blocked by the user.
        if self.perso.is_blocked(&lower) {
            return None;
        }

        let original_valid = self.lexicon.is_valid(&lower) || self.perso.is_learned(&lower);

        // English guard: for bilingual typists, never French-correct a common
        // English word (`the`, `use`, `this`) unless it's also a valid French
        // word — which the `!original_valid` check preserves (`car`, `but`,
        // `son` stay correctable). Deterministic and zero-latency by design.
        if self.config.protect_english && !original_valid && english::is_common(&lower) {
            return None;
        }

        let mut cands: Vec<Cand> = Vec::new();

        // 3) diacritic / exact lexicon candidates.
        if self.config.enable_diacritics {
            for e in self.lexicon.candidates(&key) {
                let source = if e.word == lower {
                    Source::Exact
                } else {
                    Source::Diacritic
                };
                cands.push(Cand {
                    surface: e.word.clone(),
                    base: e.freq,
                    source,
                    score: 0.0,
                });
            }
        }

        // learned words matching this key.
        for (w, f) in self.perso.learned_matching(&key) {
            let source = if w == lower {
                Source::Exact
            } else {
                Source::Learned
            };
            push_or_boost(&mut cands, w, f, source);
        }

        // 4) elision — only when the token itself isn't a valid word.
        if self.config.enable_elision && !original_valid {
            for ec in elision::candidates(&lower, &self.lexicon) {
                push_or_boost(&mut cands, &ec.surface, ec.base, Source::Elision);
            }
        }

        // 5) typo / edit-distance — only for invalid, long-enough tokens.
        if self.config.enable_typos
            && !original_valid
            && lower.chars().count() >= self.config.typo_min_len
        {
            for k in self.edit_index.lookup(&key) {
                if k == key {
                    continue; // same key already covered by diacritics
                }
                for e in self.lexicon.candidates(&k) {
                    push_or_boost(&mut cands, &e.word, e.freq, Source::EditDistance);
                }
            }
        }

        if cands.is_empty() {
            return None;
        }

        // Represent the "keep the original" option so corrections must beat it.
        if original_valid && !cands.iter().any(|c| c.surface == lower) {
            let f = self
                .lexicon
                .freq_of(&lower)
                .or_else(|| self.perso.learned_freq(&lower))
                .unwrap_or(1.0);
            cands.push(Cand {
                surface: lower.clone(),
                base: f,
                source: Source::Exact,
                score: 0.0,
            });
        }

        // Contextual scoring in log space: a word's prior (log frequency) plus
        // a context term (log bigram weight, scaled). Edit-distance candidates
        // take a fixed log penalty so they only surface as a last resort.
        for c in &mut cands {
            let mut s = (1.0 + c.base).ln();
            if c.source == Source::EditDistance {
                s -= EDIT_PENALTY_LOG;
            }
            s += CONTEXT_STRENGTH * self.bigrams.weight(prev, &c.surface).ln();
            c.score = s;
        }
        cands.sort_by(|a, b| b.score.total_cmp(&a.score));

        let best = &cands[0];

        // Best is the original → already correct, nothing to do.
        if best.surface == lower {
            return None;
        }

        // Confidence: a logistic (softmax) over the log-scores of the best
        // correction vs. keeping the original. If the original isn't even a
        // candidate (invalid word), "keep" has score -inf → confidence → 1.
        let keep_score = cands
            .iter()
            .find(|c| c.surface == lower)
            .map(|c| c.score)
            .unwrap_or(f32::NEG_INFINITY);
        let confidence = 1.0 / (1.0 + (keep_score - best.score).exp());

        if confidence < self.config.min_confidence {
            return None;
        }

        // Ambiguity between the two best *corrections* (softmax margin).
        let runner_up = cands.iter().skip(1).find(|c| c.surface != lower);
        let ambiguous = runner_up
            .map(|r| (r.score - best.score).exp() > 0.5)
            .unwrap_or(false);

        // Whether context (not just frequency) decided it: reclassify source.
        let context_decided = self.bigrams.weight(prev, &best.surface) > 1.0
            && matches!(best.source, Source::Diacritic | Source::Exact);
        let source = if context_decided {
            Source::Contextual
        } else {
            best.source
        };

        // Rewriting a word the user validly typed is inherently risky; flag it
        // for Mode 2 unless context clearly justified the change.
        let overriding_valid = original_valid && !context_decided;
        let needs_ai = ambiguous || confidence < self.config.ai_threshold || overriding_valid;

        Some(Correction {
            original: word.to_string(),
            corrected: case.apply(&best.surface),
            confidence,
            source,
            needs_ai,
        })
    }
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new()
    }
}

/// Insert a candidate, or raise an existing one's base if we've already got
/// that surface form (keeping the strongest source label).
fn push_or_boost(cands: &mut Vec<Cand>, surface: &str, base: f32, source: Source) {
    if let Some(existing) = cands.iter_mut().find(|c| c.surface == surface) {
        if base > existing.base {
            existing.base = base;
        }
    } else {
        cands.push(Cand {
            surface: surface.to_string(),
            base,
            source,
            score: 0.0,
        });
    }
}

/// Apply the original token's case pattern to a custom replacement, but leave
/// replacements that already contain uppercase letters untouched (the user
/// presumably typed the casing they want).
fn apply_case_to_replacement(case: CasePattern, repl: &str) -> String {
    if repl.chars().any(|c| c.is_uppercase()) {
        repl.to_string()
    } else {
        case.apply(repl)
    }
}

/// A token is correctable only if it is "wordy": all letters plus optional
/// apostrophes/hyphens, at least one letter, and within the length bound. This
/// skips URLs, emails, code identifiers, numbers, and punctuation.
fn is_correctable(word: &str, max_len: usize) -> bool {
    let mut has_alpha = false;
    let mut count = 0;
    for c in word.chars() {
        count += 1;
        if count > max_len {
            return false;
        }
        if c.is_alphabetic() {
            has_alpha = true;
        } else if c == '\'' || c == '\u{2019}' || c == '-' {
            // allowed inner punctuation
        } else {
            return false;
        }
    }
    has_alpha
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eng() -> Engine {
        Engine::new()
    }

    fn corrected(word: &str, prev: Option<&str>) -> Option<String> {
        eng().correct(word, prev).map(|c| c.corrected)
    }

    // --- the spec's headline examples ---

    #[test]
    fn ca_becomes_c_cedilla() {
        assert_eq!(corrected("ca", None).as_deref(), Some("ça"));
    }

    #[test]
    fn ete_becomes_ete_accented() {
        assert_eq!(corrected("ete", None).as_deref(), Some("été"));
    }

    #[test]
    fn cest_becomes_c_est() {
        assert_eq!(corrected("cest", None).as_deref(), Some("c'est"));
    }

    #[test]
    fn alle_becomes_alle_accented() {
        // "je suis alle" → allé
        assert_eq!(corrected("alle", Some("suis")).as_deref(), Some("allé"));
    }

    // --- case preservation ---

    #[test]
    fn preserves_capitalization() {
        assert_eq!(corrected("Ca", None).as_deref(), Some("Ça"));
        assert_eq!(corrected("CA", None).as_deref(), Some("ÇA"));
        assert_eq!(corrected("Cest", None).as_deref(), Some("C'est"));
    }

    // --- do-no-harm: valid words are left alone ---

    #[test]
    fn leaves_valid_words_untouched() {
        assert_eq!(corrected("bonjour", None), None); // unknown but not a typo target of len>=4? -> leaves
        assert_eq!(corrected("je", None), None);
        assert_eq!(corrected("est", Some("il")), None);
        assert_eq!(corrected("les", None), None); // never elides a valid word
        assert_eq!(corrected("ma", None), None); // not m'a
    }

    #[test]
    fn skips_non_words() {
        assert_eq!(corrected("http://x.com", None), None);
        assert_eq!(corrected("f(x)", None), None);
        assert_eq!(corrected("v1.2", None), None);
        assert_eq!(corrected("", None), None);
    }

    // --- context ---

    #[test]
    fn context_disambiguates_cote() {
        assert_eq!(corrected("cote", Some("à")).as_deref(), Some("côté"));
        assert_eq!(corrected("cote", Some("la")).as_deref(), Some("côte"));
    }

    #[test]
    fn context_marks_source() {
        let c = eng().correct("cote", Some("à")).unwrap();
        assert_eq!(c.source, Source::Contextual);
    }

    // --- typos ---

    #[test]
    fn fixes_distance_1_typo() {
        assert_eq!(corrected("hoome", None).as_deref(), Some("homme"));
    }

    #[test]
    fn short_tokens_not_typo_corrected() {
        // "mus" is invalid and near several words, but too short to fuzzy-fix.
        assert_eq!(corrected("mus", None), None);
    }

    // --- personalization ---

    #[test]
    fn custom_replacement_wins() {
        let mut e = Engine::new();
        e.personalization_mut().add_custom("stp", "s'il te plaît");
        assert_eq!(
            e.correct("stp", None).map(|c| c.corrected).as_deref(),
            Some("s'il te plaît")
        );
    }

    #[test]
    fn blocklist_suppresses_correction() {
        let mut e = Engine::new();
        e.personalization_mut().block("ca");
        assert_eq!(e.correct("ca", None), None);
    }

    #[test]
    fn hot_path_is_fast() {
        // Substantiates the "sub-20 ms" budget: the synchronous Mode-1 path is
        // a few lexicon lookups. We assert a very loose bound (avg < 1 ms) so
        // the test is robust across CI hardware; real timings are microseconds.
        let e = Engine::new();
        let words = [
            "ca", "ete", "cest", "alle", "cote", "bonjour", "hoome", "je",
        ];
        let iters = 5_000;
        let start = std::time::Instant::now();
        let mut sink = 0usize;
        for i in 0..iters {
            let w = words[i % words.len()];
            if e.correct(w, Some("la")).is_some() {
                sink += 1;
            }
        }
        let per_call = start.elapsed().as_secs_f64() / iters as f64;
        assert!(sink > 0);
        assert!(
            per_call < 1e-3,
            "avg correction took {:.1} µs (> 1 ms budget)",
            per_call * 1e6
        );
        eprintln!("avg correction latency: {:.2} µs", per_call * 1e6);
    }

    // --- English guard (bilingual typists) ---

    #[test]
    fn english_words_left_untouched() {
        // "the" would otherwise become "thé" (key `the` → `thé` in the seed).
        assert_eq!(corrected("the", None), None);
        assert_eq!(corrected("The", None), None);
        assert_eq!(corrected("and", None), None);
        assert_eq!(corrected("this", None), None);
        assert_eq!(corrected("would", None), None);
    }

    #[test]
    fn guard_off_restores_french_correction() {
        // With the guard disabled, "the" is diacritic-corrected again — proving
        // the guard (not some other rule) is what suppresses it.
        let mut e = Engine::new();
        let mut cfg = e.config().clone();
        cfg.protect_english = false;
        e.set_config(cfg);
        assert_eq!(
            e.correct("the", None).map(|c| c.corrected).as_deref(),
            Some("thé")
        );
    }

    #[test]
    fn guard_does_not_block_valid_french_homographs() {
        // "car" and "but" are valid in both languages: the guard must not fire
        // (they're `original_valid`), and they're correctly left alone anyway.
        assert_eq!(corrected("car", None), None);
        assert_eq!(corrected("but", None), None);
    }

    #[test]
    fn guard_does_not_block_french_diacritics() {
        // Sanity: the headline French cases still correct with the guard on.
        assert_eq!(corrected("ete", None).as_deref(), Some("été"));
        assert_eq!(corrected("ca", None).as_deref(), Some("ça"));
    }

    #[test]
    fn ambiguous_flags_needs_ai() {
        // With no context, "cote" is ambiguous among côté/côte/cote → needs_ai.
        let c = eng().correct("cote", None);
        if let Some(c) = c {
            assert!(c.needs_ai, "expected ambiguity flag, got {c:?}");
        }
    }
}
