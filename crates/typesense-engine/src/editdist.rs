//! Typo correction via a SymSpell-style deletion index.
//!
//! For genuine misspellings (not just missing accents) we need fuzzy matching
//! against the lexicon. Scanning every word per keystroke is too slow on a
//! 140k-entry lexicon, so we use the SymSpell trick: precompute, for every
//! lexicon key, all strings obtained by deleting one character, and index
//! `delete_variant → keys`. At query time we do the same deletes on the input
//! and intersect — this finds all keys within edit distance 1 in O(query_len)
//! lookups instead of O(lexicon_size).
//!
//! We cap at edit distance 1 by default: it is both fast and precise (distance
//! 2 produces too many spurious corrections for short French words).

use std::collections::{HashMap, HashSet};

use crate::lexicon::Lexicon;

/// Deletion index over the lexicon's deaccented keys.
#[derive(Debug, Default, Clone)]
pub struct EditIndex {
    /// delete-variant (or exact key) → list of full keys that produce it.
    deletes: HashMap<String, Vec<String>>,
    max_distance: u8,
}

impl EditIndex {
    /// Build a distance-1 index from a lexicon.
    pub fn build(lex: &Lexicon) -> EditIndex {
        let mut idx = EditIndex {
            deletes: HashMap::new(),
            max_distance: 1,
        };
        for key in lex.keys() {
            // The key maps to itself (distance 0)…
            idx.push(key.to_string(), key);
            // …and every single-deletion variant maps back to it (distance 1).
            for d in deletes_1(key) {
                idx.push(d, key);
            }
        }
        // De-dup the posting lists to keep lookups tight.
        for v in idx.deletes.values_mut() {
            v.sort();
            v.dedup();
        }
        idx
    }

    fn push(&mut self, variant: String, key: &str) {
        self.deletes
            .entry(variant)
            .or_default()
            .push(key.to_string());
    }

    /// Return lexicon keys within edit distance ≤ `max_distance` of `query`.
    /// The query itself is included if present (distance 0); callers decide
    /// whether an exact-key match counts as "already correct".
    pub fn lookup(&self, query: &str) -> Vec<String> {
        let mut cand_keys: HashSet<&str> = HashSet::new();

        // Keys whose delete-set contains the query (query is a deletion of them),
        // plus the exact key if it exists.
        if let Some(keys) = self.deletes.get(query) {
            cand_keys.extend(keys.iter().map(String::as_str));
        }
        // Keys sharing a deletion with the query (both one delete away).
        for d in deletes_1(query) {
            if let Some(keys) = self.deletes.get(&d) {
                cand_keys.extend(keys.iter().map(String::as_str));
            }
        }

        cand_keys
            .into_iter()
            .filter(|k| within(query, k, self.max_distance))
            .map(str::to_string)
            .collect()
    }
}

/// All strings formed by deleting exactly one (Unicode) character from `s`.
fn deletes_1(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 1 {
        return Vec::new();
    }
    (0..chars.len())
        .map(|i| {
            let mut t = String::with_capacity(s.len());
            t.extend(&chars[..i]);
            t.extend(&chars[i + 1..]);
            t
        })
        .collect()
}

/// True if the Levenshtein distance between `a` and `b` is ≤ `max`.
/// Uses a short-circuiting banded computation; adequate for small `max`.
fn within(a: &str, b: &str, max: u8) -> bool {
    levenshtein_capped(a, b, max as usize).is_some()
}

/// Levenshtein distance, returning `None` as soon as it provably exceeds `cap`.
fn levenshtein_capped(a: &str, b: &str, cap: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (la, lb) = (a.len(), b.len());
    if la.abs_diff(lb) > cap {
        return None;
    }
    let mut prev: Vec<usize> = (0..=lb).collect();
    let mut curr = vec![0usize; lb + 1];
    for i in 1..=la {
        curr[0] = i;
        let mut row_min = curr[0];
        for j in 1..=lb {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
            row_min = row_min.min(curr[j]);
        }
        if row_min > cap {
            return None;
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    let d = prev[lb];
    (d <= cap).then_some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levenshtein_basic() {
        assert_eq!(levenshtein_capped("chien", "chien", 2), Some(0));
        assert_eq!(levenshtein_capped("chein", "chien", 2), Some(2)); // transposition = 2 edits
        assert_eq!(levenshtein_capped("bojour", "bonjour", 1), Some(1));
        assert_eq!(levenshtein_capped("abc", "xyz", 1), None);
    }

    #[test]
    fn finds_distance_1_typo() {
        let lex = Lexicon::embedded();
        let idx = EditIndex::build(&lex);
        // "bexu"? use a seed word: "homme" -> typo "hoome" (extra o) dist 1
        let hits = idx.lookup("hoome");
        assert!(hits.iter().any(|k| k == "homme"), "hits: {hits:?}");
    }

    #[test]
    fn missing_letter_typo() {
        let lex = Lexicon::embedded();
        let idx = EditIndex::build(&lex);
        // "anee" -> "annee" (key of année) dist 1 (missing n)
        let hits = idx.lookup("anee");
        assert!(hits.iter().any(|k| k == "annee"), "hits: {hits:?}");
    }
}
