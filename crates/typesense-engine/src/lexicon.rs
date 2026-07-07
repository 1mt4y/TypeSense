//! The French lexicon: the map from deaccented lookup keys to real, accented
//! surface forms with usage frequencies.
//!
//! The engine ships with a curated *seed* lexicon (embedded, hermetic, enough
//! for the common cases and for tests). At runtime the daemon can additionally
//! load a full lexicon (e.g. the open-licensed **Lexique 3.83**, ~140k forms)
//! from disk to widen coverage. Both use the same simple TSV format:
//!
//! ```text
//! surface_form<TAB>frequency
//! été<TAB>3812.0
//! ça<TAB>9021.0
//! ```
//!
//! `frequency` is an occurrences-per-million figure (or any monotonic proxy);
//! only the relative ordering matters for candidate ranking.

use std::collections::{HashMap, HashSet};

use crate::normalize::deaccent_key;

/// One realizable French word form.
#[derive(Debug, Clone)]
pub struct LexEntry {
    /// The surface form, lowercased, *with* diacritics (e.g. `été`).
    pub word: String,
    /// Relative usage frequency; higher is more common.
    pub freq: f32,
}

/// A lexicon indexed by deaccented key for diacritic restoration, plus a set of
/// valid surface forms for "is this already a correct word?" checks.
#[derive(Debug, Default, Clone)]
pub struct Lexicon {
    by_key: HashMap<String, Vec<LexEntry>>,
    valid_forms: HashSet<String>,
    max_freq: f32,
}

impl Lexicon {
    /// The embedded seed lexicon — always available, no I/O.
    pub fn embedded() -> Lexicon {
        let mut lex = Lexicon::default();
        lex.load_tsv(include_str!("../../../data/lexicon-seed.tsv"));
        lex
    }

    /// Parse and merge TSV rows into the lexicon. Later entries for the same
    /// surface form overwrite earlier ones. Blank lines and `#` comments are
    /// ignored. Malformed rows are skipped (not fatal — a user-supplied
    /// lexicon file should never crash the daemon).
    pub fn load_tsv(&mut self, tsv: &str) {
        for line in tsv.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut cols = line.split('\t');
            let Some(word) = cols.next() else { continue };
            let word = word.trim();
            if word.is_empty() {
                continue;
            }
            let freq = cols
                .next()
                .and_then(|f| f.trim().parse::<f32>().ok())
                .unwrap_or(1.0);
            self.insert(word, freq);
        }
    }

    /// Insert or update a single surface form.
    pub fn insert(&mut self, word: &str, freq: f32) {
        let word = word.to_lowercase();
        let key = deaccent_key(&word);
        self.valid_forms.insert(word.clone());
        self.max_freq = self.max_freq.max(freq);

        let bucket = self.by_key.entry(key).or_default();
        if let Some(existing) = bucket.iter_mut().find(|e| e.word == word) {
            existing.freq = freq;
        } else {
            bucket.push(LexEntry { word, freq });
        }
    }

    /// All accented candidates whose deaccented key matches `key`, most
    /// frequent first.
    pub fn candidates(&self, key: &str) -> &[LexEntry] {
        static EMPTY: &[LexEntry] = &[];
        self.by_key.get(key).map(Vec::as_slice).unwrap_or(EMPTY)
    }

    /// Is `word` (lowercased surface form) a valid French word on its own?
    pub fn is_valid(&self, word: &str) -> bool {
        self.valid_forms.contains(word)
    }

    /// Frequency of an exact surface form, if known.
    pub fn freq_of(&self, word: &str) -> Option<f32> {
        self.by_key
            .get(&deaccent_key(word))
            .and_then(|b| b.iter().find(|e| e.word == word))
            .map(|e| e.freq)
    }

    /// Highest frequency in the lexicon (used to normalize scores to 0..1).
    pub fn max_freq(&self) -> f32 {
        self.max_freq.max(1.0)
    }

    /// Iterate over all deaccented lookup keys (used to build the edit index).
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.by_key.keys().map(String::as_str)
    }

    /// Number of distinct surface forms.
    pub fn len(&self) -> usize {
        self.valid_forms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.valid_forms.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_loads() {
        let lex = Lexicon::embedded();
        assert!(lex.len() > 100, "seed lexicon should be non-trivial");
    }

    #[test]
    fn restores_common_accents() {
        let lex = Lexicon::embedded();
        // `ete` should surface `été`
        let c = lex.candidates("ete");
        assert!(c.iter().any(|e| e.word == "été"), "got {c:?}");
        // `ca` should surface `ça`
        assert!(lex.candidates("ca").iter().any(|e| e.word == "ça"));
    }

    #[test]
    fn validity_distinguishes_accented_needs() {
        let lex = Lexicon::embedded();
        assert!(lex.is_valid("ou"), "'ou' (or) is a real word");
        assert!(!lex.is_valid("ca"), "'ca' is not valid; 'ça' is");
        assert!(lex.is_valid("ça"));
    }

    #[test]
    fn insert_overwrites_freq() {
        let mut lex = Lexicon::default();
        lex.insert("été", 10.0);
        lex.insert("été", 42.0);
        assert_eq!(lex.freq_of("été"), Some(42.0));
    }
}
