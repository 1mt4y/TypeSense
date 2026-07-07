//! Contextual rescoring via a bigram model.
//!
//! Diacritic restoration is frequently ambiguous in isolation (`cote` could be
//! `côté`, `côte`, or `cote`; `est` could stay `est` or become `es`). The
//! preceding word usually resolves it (`à côté`, `la côte`, `tu es`). This
//! module holds `(prev, word) → multiplier` weights and applies them to
//! candidate scores. Unknown pairs are neutral (1.0), so with no signal the
//! engine falls back to raw frequency.

use std::collections::HashMap;

use crate::normalize::deaccent_key;

/// Bigram weights used to bias candidate ranking by preceding context.
#[derive(Debug, Default, Clone)]
pub struct BigramModel {
    /// Keyed by (prev_lower_accented, word_lower_accented).
    weights: HashMap<(String, String), f32>,
    /// Fallback keyed by (deaccent(prev), word) for robustness when the
    /// previous token's accents differ from the seed's.
    deaccented: HashMap<(String, String), f32>,
}

impl BigramModel {
    /// The embedded seed bigram table.
    pub fn embedded() -> BigramModel {
        let mut m = BigramModel::default();
        m.load_tsv(include_str!("../../../data/bigrams-seed.tsv"));
        m
    }

    /// Parse and merge `prev<TAB>word<TAB>weight` rows. Malformed rows skipped.
    pub fn load_tsv(&mut self, tsv: &str) {
        for line in tsv.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut cols = line.split('\t');
            let (Some(prev), Some(word), Some(w)) = (cols.next(), cols.next(), cols.next()) else {
                continue;
            };
            let Ok(weight) = w.trim().parse::<f32>() else {
                continue;
            };
            let prev = prev.trim().to_lowercase();
            let word = word.trim().to_lowercase();
            self.deaccented
                .insert((deaccent_key(&prev), word.clone()), weight);
            self.weights.insert((prev, word), weight);
        }
    }

    /// Multiplier for `word` given the immediately preceding word `prev`.
    /// Returns 1.0 when there is no signal (unknown pair or no previous word).
    pub fn weight(&self, prev: Option<&str>, word: &str) -> f32 {
        let Some(prev) = prev else { return 1.0 };
        let prev = prev.to_lowercase();
        let word = word.to_lowercase();
        if let Some(&w) = self.weights.get(&(prev.clone(), word.clone())) {
            return w;
        }
        if let Some(&w) = self.deaccented.get(&(deaccent_key(&prev), word)) {
            return w;
        }
        1.0
    }

    pub fn len(&self) -> usize {
        self.weights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.weights.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boosts_known_bigrams() {
        let m = BigramModel::embedded();
        assert!(m.weight(Some("à"), "côté") > 1.0);
        assert!(m.weight(Some("la"), "côte") > 1.0);
        assert!(m.weight(Some("tu"), "es") > m.weight(Some("tu"), "est"));
    }

    #[test]
    fn unknown_is_neutral() {
        let m = BigramModel::embedded();
        assert_eq!(m.weight(Some("xyzzy"), "quux"), 1.0);
        assert_eq!(m.weight(None, "côté"), 1.0);
    }

    #[test]
    fn deaccented_prev_still_matches() {
        let m = BigramModel::embedded();
        // even if the previous token came through without its accent
        assert!(m.weight(Some("a"), "été") > 1.0);
    }
}
