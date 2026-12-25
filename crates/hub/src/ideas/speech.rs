//! IDEA-003: a talk as numbered sentences. An agent reads a talk by these numbers, and points at
//! what somebody said by them: it never has to copy the words, so it cannot change them.
//!
//! A sentence is a byte range of the talk, without the white space around it. The ranges follow one
//! another and miss nothing but white space. A talk never changes, so its numbers never do either.

use std::ops::Range;

/// A transcript without punctuation is cut at a space once a sentence is this long, in bytes, and
/// anywhere once it is twice as long: not every language has spaces.
const LONG: usize = 280;

/// The sentences of `talk`, in order: a line ends one, and so does `.`, `?` or `!` before a space.
pub fn sentences(talk: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    // Whether a full stop was the last mark, not counting what closes a quote or a bracket.
    let mut stopped = false;
    for (at, c) in talk.char_indices() {
        let end = at + c.len_utf8();
        match c {
            '\n' => {
                push(talk, from..at, &mut out);
                from = end;
                stopped = false;
            }
            // These end a sentence with no space after them.
            '。' | '！' | '？' => {
                push(talk, from..end, &mut out);
                from = end;
                stopped = false;
            }
            '.' | '?' | '!' | '…' => stopped = true,
            '"' | '\'' | ')' | ']' | '”' | '’' | '»' => {}
            c if c.is_whitespace() && (stopped || at - from >= LONG) => {
                push(talk, from..at, &mut out);
                from = end;
                stopped = false;
            }
            _ if end - from >= 2 * LONG => {
                push(talk, from..end, &mut out);
                from = end;
                stopped = false;
            }
            _ => stopped = false,
        }
    }
    push(talk, from..talk.len(), &mut out);
    out
}

/// Adds `range` without the white space around it, if anything is left.
fn push(talk: &str, range: Range<usize>, out: &mut Vec<Range<usize>>) {
    let words = &talk[range.clone()];
    let start = range.start + (words.len() - words.trim_start().len());
    let end = start + words.trim().len();
    if end > start {
        out.push(start..end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(talk: &str) -> Vec<&str> {
        sentences(talk).into_iter().map(|r| &talk[r]).collect()
    }

    #[test]
    fn a_sentence_ends_at_a_stop_or_a_line() {
        assert_eq!(
            cut("Keith: what if? It rings \"once.\" Then (maybe!) no\n\n  3.5 times a day...  ok"),
            [
                "Keith: what if?",
                "It rings \"once.\"",
                "Then (maybe!)",
                "no",
                "3.5 times a day...",
                "ok"
            ]
        );
        assert_eq!(cut("一つ。二つ？はい"), ["一つ。", "二つ？", "はい"]);
        assert_eq!(cut("  \n \t\n"), Vec::<&str>::new());
        assert_eq!(cut("one"), ["one"]);
        assert_eq!(cut("one.\r\ntwo\r\n"), ["one.", "two"]);
    }

    #[test]
    fn speech_without_a_stop_is_cut_between_words() {
        let talk = "and then we é ".repeat(200);
        let all = sentences(&talk);
        assert!(all.len() > 5);
        assert!(all.iter().all(|r| r.len() < LONG + 20));
        let words: Vec<&str> = all
            .iter()
            .flat_map(|r| talk[r.clone()].split(' '))
            .collect();
        assert_eq!(words, talk.split_whitespace().collect::<Vec<_>>());
        let none = "我说了一个小时，".repeat(500);
        let all = sentences(&none);
        assert!(all.iter().all(|r| r.len() < 2 * LONG + 4));
        assert_eq!(all.iter().map(|r| r.len()).sum::<usize>(), none.len());
    }

    #[test]
    fn nothing_but_white_space_is_left_out() {
        let talk = "A.B. c?! d \u{a0} e…\n\nf\u{2003}g . . h";
        let mut rest = String::new();
        let mut at = 0;
        for r in sentences(talk) {
            assert!(r.start >= at);
            rest.push_str(&talk[at..r.start]);
            at = r.end;
        }
        rest.push_str(&talk[at..]);
        assert_eq!(rest.trim(), "");
    }
}
