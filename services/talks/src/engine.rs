//! What turns sound into words.

use serde::{Deserialize, Serialize};

/// Some words and when they were said, in milliseconds from the start of the sound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EngineError(pub String);

/// Hears 16 kHz mono samples. It may take every core for many seconds, so it is called off the
/// async threads, and one call at a time.
pub trait Engine: Send + Sync + 'static {
    fn hear(&self, samples: &[f32]) -> Result<Vec<Segment>, EngineError>;
}

/// Whether `text` is a note about sound that is not speech, like `[BLANK_AUDIO]` or `(music)`.
pub fn is_non_speech(text: &str) -> bool {
    let t = text.trim();
    let inner = [('[', ']'), ('(', ')'), ('*', '*')]
        .iter()
        .find_map(|&(open, close)| t.strip_prefix(open)?.strip_suffix(close));
    match inner {
        _ if t.is_empty() => true,
        Some(inner) => {
            let inner = inner.trim();
            !inner.is_empty() && inner.len() <= 40 && !inner.contains(['[', ']', '(', ')'])
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bracketed_notes_are_not_speech() {
        for t in [
            "[BLANK_AUDIO]",
            " (silence) ",
            "[ Music ]",
            "*sigh*",
            "",
            "   ",
        ] {
            assert!(is_non_speech(t), "{t:?}");
        }
        for t in [
            "And so my fellow Americans",
            "[1] is a citation",
            "Hello (world)",
            "(a) or (b)",
            "*",
        ] {
            assert!(!is_non_speech(t), "{t:?}");
        }
    }
}
