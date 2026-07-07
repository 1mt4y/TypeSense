//! User personalization consulted by the engine at correction time.
//!
//! Three kinds of user data influence corrections:
//! - **custom replacements**: exact `typed → output` mappings (highest priority,
//!   e.g. `stp → s'il te plaît`, or fixing a name).
//! - **blocklist**: tokens the user never wants auto-corrected (populated e.g.
//!   when they immediately undo a correction — "reject = learn").
//! - **learned words**: surface forms the user uses that the lexicon doesn't
//!   know, treated as valid and rankable.
//!
//! The struct is serializable so `typesense-core` can persist it to disk; the
//! engine only reads it during correction.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::normalize::deaccent_key;

/// Per-user overlay applied on top of the base lexicon during correction.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Personalization {
    /// Exact replacements keyed by the lowercased typed token.
    #[serde(default)]
    custom: HashMap<String, String>,
    /// Lowercased typed tokens that must never be auto-corrected.
    #[serde(default)]
    blocked: HashSet<String>,
    /// User words treated as valid, with a frequency weight for ranking.
    #[serde(default)]
    learned: HashMap<String, f32>,
}

impl Personalization {
    pub fn new() -> Self {
        Self::default()
    }

    // --- custom replacements ---

    /// Define a custom replacement (`typed` is matched case-insensitively).
    pub fn add_custom(&mut self, typed: &str, output: &str) {
        self.custom
            .insert(typed.to_lowercase(), output.to_string());
    }

    pub fn remove_custom(&mut self, typed: &str) {
        self.custom.remove(&typed.to_lowercase());
    }

    /// The custom replacement for `lower` (already lowercased), if any.
    pub fn custom_for(&self, lower: &str) -> Option<&str> {
        self.custom.get(lower).map(String::as_str)
    }

    pub fn customs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.custom.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    // --- blocklist ---

    pub fn block(&mut self, typed: &str) {
        self.blocked.insert(typed.to_lowercase());
    }

    pub fn unblock(&mut self, typed: &str) {
        self.blocked.remove(&typed.to_lowercase());
    }

    pub fn is_blocked(&self, lower: &str) -> bool {
        self.blocked.contains(lower)
    }

    pub fn blocked_words(&self) -> impl Iterator<Item = &str> {
        self.blocked.iter().map(String::as_str)
    }

    // --- learned words ---

    /// Record (or reinforce) a user word. Repeated use raises its weight.
    pub fn learn(&mut self, word: &str, bump: f32) {
        let w = word.to_lowercase();
        let e = self.learned.entry(w).or_insert(0.0);
        *e += bump;
    }

    pub fn forget(&mut self, word: &str) {
        self.learned.remove(&word.to_lowercase());
    }

    pub fn is_learned(&self, lower: &str) -> bool {
        self.learned.contains_key(lower)
    }

    pub fn learned_freq(&self, lower: &str) -> Option<f32> {
        self.learned.get(lower).copied()
    }

    /// Learned surface forms whose deaccented key equals `key`.
    pub fn learned_matching<'a>(&'a self, key: &'a str) -> impl Iterator<Item = (&'a str, f32)> {
        self.learned
            .iter()
            .filter(move |(w, _)| deaccent_key(w) == key)
            .map(|(w, f)| (w.as_str(), *f))
    }

    pub fn learned_words(&self) -> impl Iterator<Item = (&str, f32)> {
        self.learned.iter().map(|(k, v)| (k.as_str(), *v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_roundtrip() {
        let mut p = Personalization::new();
        p.add_custom("STP", "s'il te plaît");
        assert_eq!(p.custom_for("stp"), Some("s'il te plaît"));
        p.remove_custom("stp");
        assert_eq!(p.custom_for("stp"), None);
    }

    #[test]
    fn blocklist() {
        let mut p = Personalization::new();
        p.block("Ca");
        assert!(p.is_blocked("ca"));
        p.unblock("ca");
        assert!(!p.is_blocked("ca"));
    }

    #[test]
    fn learning_matches_by_key() {
        let mut p = Personalization::new();
        p.learn("café", 3.0);
        p.learn("café", 2.0);
        assert_eq!(p.learned_freq("café"), Some(5.0));
        let matched: Vec<_> = p.learned_matching("cafe").collect();
        assert_eq!(matched, vec![("café", 5.0)]);
    }
}
