//! Text normalization: diacritic stripping and case detection/restoration.
//!
//! The correction engine keys its lexicon on the *deaccented, lowercased* form
//! of a word. When a user types `ete`, we look it up under `ete` and find the
//! real word `été`. To make the replacement feel native, we then re-apply the
//! original word's capitalization pattern (`Ete` → `Été`, `ETE` → `ÉTÉ`).

use unicode_normalization::UnicodeNormalization;

/// Capitalization pattern of a token, used to re-apply case after correction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CasePattern {
    /// `mot` — all lowercase (or no cased characters at all).
    Lower,
    /// `Mot` — first letter uppercase, rest lowercase.
    Title,
    /// `MOT` — all uppercase (2+ letters).
    Upper,
    /// Anything else (`mOt`, `McDo`, …) — we leave replacements lowercase-ish
    /// and only uppercase the first letter if the original started uppercase.
    Mixed { first_upper: bool },
}

impl CasePattern {
    /// Detect the capitalization pattern of `s`.
    pub fn detect(s: &str) -> CasePattern {
        let letters: Vec<char> = s.chars().filter(|c| c.is_alphabetic()).collect();
        if letters.is_empty() {
            return CasePattern::Lower;
        }
        let all_upper = letters.iter().all(|c| c.is_uppercase());
        let all_lower = letters.iter().all(|c| c.is_lowercase());
        let first_upper = letters[0].is_uppercase();

        if all_lower {
            CasePattern::Lower
        } else if all_upper && letters.len() >= 2 {
            CasePattern::Upper
        } else if first_upper && letters[1..].iter().all(|c| c.is_lowercase()) {
            CasePattern::Title
        } else if all_upper {
            // single uppercase letter → treat as Title
            CasePattern::Title
        } else {
            CasePattern::Mixed { first_upper }
        }
    }

    /// Apply this pattern to a lowercase replacement string.
    pub fn apply(self, lower: &str) -> String {
        match self {
            CasePattern::Lower => lower.to_string(),
            CasePattern::Upper => lower.to_uppercase(),
            CasePattern::Title | CasePattern::Mixed { first_upper: true } => title_case(lower),
            CasePattern::Mixed { first_upper: false } => lower.to_string(),
        }
    }
}

/// Uppercase only the first character of `s`, leaving the rest untouched.
/// Handles the fact that an apostrophe-elided form like `c'est` should
/// capitalize the letter *before* the apostrophe (`C'est`), which falls out
/// naturally since `c` is the first char.
fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Strip French diacritics and fold to a canonical lowercase lookup key.
///
/// - `é è ê ë` → `e`, `à â` → `a`, `ù û` → `u`, `î ï` → `i`, `ô` → `o`, `ç` → `c`
/// - ligatures: `œ` → `oe`, `æ` → `ae`
/// - the result is lowercased.
///
/// We use Unicode NFD decomposition to split base letters from combining
/// marks, then drop the marks. Precomposed ligatures are expanded manually
/// because NFD does not decompose them.
pub fn deaccent_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'œ' | 'Œ' => out.push_str("oe"),
            'æ' | 'Æ' => out.push_str("ae"),
            'ç' | 'Ç' => out.push('c'),
            '\'' | '\u{2019}' => out.push('\''), // keep apostrophes as-is
            _ => {
                // NFD-decompose and keep only non-combining characters.
                for d in c.nfd() {
                    if !is_combining_mark(d) {
                        out.extend(d.to_lowercase());
                    }
                }
            }
        }
    }
    out
}

/// True for Unicode combining diacritical marks (U+0300..=U+036F covers the
/// accents produced by NFD decomposition of Latin-1 French letters).
fn is_combining_mark(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deaccents_french_letters() {
        assert_eq!(deaccent_key("été"), "ete");
        assert_eq!(deaccent_key("ça"), "ca");
        assert_eq!(deaccent_key("élève"), "eleve");
        assert_eq!(deaccent_key("où"), "ou");
        assert_eq!(deaccent_key("garçon"), "garcon");
        assert_eq!(deaccent_key("cœur"), "coeur");
        assert_eq!(deaccent_key("Août"), "aout");
        assert_eq!(deaccent_key("naïf"), "naif");
    }

    #[test]
    fn preserves_apostrophe() {
        assert_eq!(deaccent_key("c'est"), "c'est");
        assert_eq!(deaccent_key("l\u{2019}été"), "l'ete");
    }

    #[test]
    fn detects_case() {
        assert_eq!(CasePattern::detect("mot"), CasePattern::Lower);
        assert_eq!(CasePattern::detect("Mot"), CasePattern::Title);
        assert_eq!(CasePattern::detect("MOT"), CasePattern::Upper);
        assert_eq!(CasePattern::detect("ca"), CasePattern::Lower);
        assert_eq!(CasePattern::detect("A"), CasePattern::Title);
    }

    #[test]
    fn reapplies_case() {
        assert_eq!(CasePattern::Lower.apply("ça"), "ça");
        assert_eq!(CasePattern::Title.apply("ça"), "Ça");
        assert_eq!(CasePattern::Upper.apply("ça"), "ÇA");
        assert_eq!(CasePattern::Title.apply("été"), "Été");
        assert_eq!(CasePattern::Upper.apply("c'est"), "C'EST");
        assert_eq!(CasePattern::Title.apply("c'est"), "C'est");
    }
}
