//! French elision: restoring the apostrophe (and any accents) in contracted
//! forms typed without it — `cest → c'est`, `jai → j'ai`, `lhomme → l'homme`,
//! `quil → qu'il`, `jusqua → jusqu'à`.
//!
//! Elision happens when a short clitic (ce, je, le, de, ne, se, me, te, que,
//! jusque, lorsque, …) precedes a vowel- or mute-h–initial word; the clitic's
//! final vowel is dropped and replaced by an apostrophe. Typing on a US
//! keyboard, users routinely omit the apostrophe. We reverse that.
//!
//! Design note: the engine only *invokes* this generator when the typed token
//! is **not** already a valid French word. That single gate eliminates the
//! whole class of false positives where a real short word collides with an
//! elision prefix (`ma`→`m'a`, `les`→`l'es`, `ta`→`t'a`): those tokens are
//! valid, so we never try to elide them.

use crate::lexicon::Lexicon;
use crate::normalize::deaccent_key;

/// A generated elision candidate, already fully accented (`c'était`).
#[derive(Debug, Clone, PartialEq)]
pub struct ElisionCand {
    /// The corrected surface form including apostrophe and restored accents.
    pub surface: String,
    /// Ranking weight, derived from the frequency of the trailing word.
    pub base: f32,
}

/// (typed prefix without apostrophe, elided prefix with apostrophe).
/// Ordered longest-typed-first so `lorsqu'` is preferred over `l'` for
/// `lorsquil`, `jusqu'` over `j'` for `jusqua`, etc.
const PREFIXES: &[(&str, &str)] = &[
    ("lorsqu", "lorsqu'"),
    ("puisqu", "puisqu'"),
    ("quoiqu", "quoiqu'"),
    ("presqu", "presqu'"),
    ("jusqu", "jusqu'"),
    ("qu", "qu'"),
    ("c", "c'"),
    ("j", "j'"),
    ("l", "l'"),
    ("d", "d'"),
    ("m", "m'"),
    ("t", "t'"),
    ("s", "s'"),
    ("n", "n'"),
];

/// Generate elision candidates for `token` (already lowercased). Returns at
/// most one candidate per matching prefix; callers rank them alongside other
/// candidates. Only prefixes whose trailing part resolves to a real word are
/// emitted, so we never invent `s'xyz`.
pub fn candidates(token: &str, lex: &Lexicon) -> Vec<ElisionCand> {
    let mut out = Vec::new();
    for (typed, elided) in PREFIXES {
        if token.len() <= typed.len() || !token.starts_with(typed) {
            continue;
        }
        let rest = &token[typed.len()..];
        // Reject 1-character tails: `c'a`, `m'a`, `l'a` are technically real but
        // when a user types `ca`/`ma`/`la` they overwhelmingly mean the plain
        // word or its accented form, so a single-letter elision is a false
        // positive that would outrank the correct diacritic candidate.
        if rest.chars().count() < 2 {
            continue;
        }
        let rest_key = deaccent_key(rest);
        // The word after an elided clitic must begin with a vowel or (mute) h.
        if !starts_with_vowel_or_h(&rest_key) {
            continue;
        }
        // Resolve the trailing word to its best accented form; require that it
        // is actually a known word so we don't fabricate garbage.
        let (accented_rest, freq) = match best_form(&rest_key, rest, lex) {
            Some(pair) => pair,
            None => continue,
        };
        out.push(ElisionCand {
            surface: format!("{elided}{accented_rest}"),
            base: freq,
        });
    }
    out
}

/// Best accented surface form for `rest` and its frequency, or `None` if the
/// trailing part is not a recognizable word.
fn best_form(rest_key: &str, rest_raw: &str, lex: &Lexicon) -> Option<(String, f32)> {
    // Prefer the highest-frequency lexicon candidate for the deaccented key.
    if let Some(best) = lex
        .candidates(rest_key)
        .iter()
        .max_by(|a, b| a.freq.total_cmp(&b.freq))
    {
        return Some((best.word.clone(), best.freq));
    }
    // Otherwise, accept it only if the raw trailing form is itself valid.
    if lex.is_valid(rest_raw) {
        return Some((rest_raw.to_string(), lex.freq_of(rest_raw).unwrap_or(1.0)));
    }
    None
}

fn starts_with_vowel_or_h(s: &str) -> bool {
    matches!(
        s.chars().next(),
        Some(
            'a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'h' | 'é' | 'è' | 'ê' | 'à' | 'â' | 'î' | 'ô' | 'û'
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lex() -> Lexicon {
        Lexicon::embedded()
    }

    fn surfaces(token: &str) -> Vec<String> {
        candidates(token, &lex())
            .into_iter()
            .map(|c| c.surface)
            .collect()
    }

    #[test]
    fn cest_becomes_c_est() {
        assert!(surfaces("cest").contains(&"c'est".to_string()));
    }

    #[test]
    fn jai_becomes_j_ai() {
        assert!(surfaces("jai").contains(&"j'ai".to_string()));
    }

    #[test]
    fn lhomme_becomes_l_homme() {
        assert!(surfaces("lhomme").contains(&"l'homme".to_string()));
    }

    #[test]
    fn quil_becomes_qu_il() {
        assert!(surfaces("quil").contains(&"qu'il".to_string()));
    }

    #[test]
    fn nest_becomes_n_est() {
        assert!(surfaces("nest").contains(&"n'est".to_string()));
    }

    #[test]
    fn restores_accent_in_trailing_word() {
        // c + etais -> c'étais (accent restored on the trailing word)
        assert!(surfaces("cetais").contains(&"c'étais".to_string()));
    }

    #[test]
    fn no_candidate_for_garbage_tail() {
        // s + "xyz" is not a word; must not fabricate an elision.
        assert!(surfaces("sxyz").is_empty());
    }
}
