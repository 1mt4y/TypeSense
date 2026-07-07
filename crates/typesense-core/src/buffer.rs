//! The shadow buffer: our private reconstruction of what the user is typing.
//!
//! Because Windows offers no universal way to read the focused text field, the
//! buffer *is* our model of the current word and a short history of preceding
//! words (for context). It is fed a stream of high-level input events and must
//! **reset itself whenever the caret may have moved out from under us** —
//! navigation, focus changes, or a Backspace at a word boundary — since a stale
//! buffer would cause us to delete the wrong characters.

/// How many previous words to retain for contextual correction.
const MAX_HISTORY: usize = 6;

/// A reconstruction of the current word plus recent word history.
#[derive(Debug, Default, Clone)]
pub struct ShadowBuffer {
    current: String,
    history: Vec<String>,
}

impl ShadowBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a printable character to the current word.
    pub fn push_char(&mut self, c: char) {
        self.current.push(c);
    }

    /// Handle a Backspace. Returns `true` if a character was removed from the
    /// current word. If the current word is already empty we cannot know what
    /// precedes the caret, so we **reset** (returning `false`) rather than risk
    /// mistracking into the history.
    pub fn backspace(&mut self) -> bool {
        if self.current.pop().is_some() {
            true
        } else {
            self.reset();
            false
        }
    }

    /// The word currently being typed (may be empty).
    pub fn current_word(&self) -> &str {
        &self.current
    }

    /// The most recently committed word, used as correction context.
    pub fn prev_word(&self) -> Option<&str> {
        self.history.last().map(String::as_str)
    }

    /// The last `n` committed words, oldest first.
    pub fn recent(&self, n: usize) -> &[String] {
        let start = self.history.len().saturating_sub(n);
        &self.history[start..]
    }

    /// Commit the current word to history and start a new one. Empty words are
    /// not recorded (e.g. double spaces).
    pub fn commit_word(&mut self) {
        if !self.current.is_empty() {
            self.history.push(std::mem::take(&mut self.current));
            if self.history.len() > MAX_HISTORY {
                let overflow = self.history.len() - MAX_HISTORY;
                self.history.drain(0..overflow);
            }
        } else {
            self.current.clear();
        }
    }

    /// Replace the current word's text in place (after an in-word correction is
    /// applied but before the delimiter commits it).
    pub fn set_current(&mut self, word: &str) {
        self.current.clear();
        self.current.push_str(word);
    }

    /// Overwrite the just-committed word in history (used when a correction is
    /// applied together with its committing delimiter).
    pub fn replace_last_committed(&mut self, word: &str) {
        if let Some(last) = self.history.last_mut() {
            *last = word.to_string();
        }
    }

    /// Discard all state — the caret position is no longer trustworthy.
    pub fn reset(&mut self) {
        self.current.clear();
        self.history.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.current.is_empty() && self.history.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_word(b: &mut ShadowBuffer, w: &str) {
        for c in w.chars() {
            b.push_char(c);
        }
    }

    #[test]
    fn tracks_current_and_history() {
        let mut b = ShadowBuffer::new();
        type_word(&mut b, "je");
        b.commit_word();
        type_word(&mut b, "suis");
        b.commit_word();
        type_word(&mut b, "alle");
        assert_eq!(b.current_word(), "alle");
        assert_eq!(b.prev_word(), Some("suis"));
        assert_eq!(b.recent(2), &["je".to_string(), "suis".to_string()]);
    }

    #[test]
    fn backspace_pops_current() {
        let mut b = ShadowBuffer::new();
        type_word(&mut b, "cat");
        assert!(b.backspace());
        assert_eq!(b.current_word(), "ca");
    }

    #[test]
    fn backspace_at_boundary_resets() {
        let mut b = ShadowBuffer::new();
        type_word(&mut b, "bonjour");
        b.commit_word();
        // caret is now after a space; a backspace here is ambiguous → reset.
        assert!(!b.backspace());
        assert!(b.is_empty());
    }

    #[test]
    fn history_is_bounded() {
        let mut b = ShadowBuffer::new();
        for i in 0..20 {
            type_word(&mut b, &format!("w{i}"));
            b.commit_word();
        }
        assert!(b.recent(100).len() <= MAX_HISTORY);
        assert_eq!(b.prev_word(), Some("w19"));
    }

    #[test]
    fn empty_word_not_committed() {
        let mut b = ShadowBuffer::new();
        b.commit_word(); // leading space
        type_word(&mut b, "x");
        b.commit_word();
        b.commit_word(); // trailing double space
        assert_eq!(b.recent(10), &["x".to_string()]);
    }

    #[test]
    fn reset_clears_everything() {
        let mut b = ShadowBuffer::new();
        type_word(&mut b, "abc");
        b.commit_word();
        b.reset();
        assert!(b.is_empty());
        assert_eq!(b.prev_word(), None);
    }
}
