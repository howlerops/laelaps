//! Words that somebody pointed at in a text that goes on changing (IDEA-046): a comment is on them, or a
//! suggested change would reword them. They are found again by what they say and by what stood around
//! them, so it doesn't matter who wrote what since, or how the text got there. `ui/places.ts` is the same
//! thing for the screens; `tests/places.json` holds both to the same answers.

use std::ops::Range;

/// Most characters kept of what stands before the words, and of what stands after them.
pub const AROUND: usize = 120;

/// So many characters that still stand right before or right after the words say that it is them. Words this
/// long or longer, twice over, say it by themselves.
const NEAR: usize = 24;
const LONG: usize = 40;
/// Fewer than this beside the words, where the text began or ended there, say nothing once it goes on.
const SOME: usize = 4;

/// Where the words are, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    At(Range<usize>),
    /// In several places that look the same from here.
    Many,
    Gone,
}

/// Finds `quote` in `text`. Where it is there more than once, the one with most of `before` right before it
/// and most of `after` right after it is meant. Words that stand there with nothing of what was around them
/// are others that read the same, and the ones that were meant are gone.
pub fn place(text: &str, quote: &str, before: &str, after: &str) -> Place {
    if quote.is_empty() {
        return Place::Gone;
    }
    let mut best: Option<(usize, usize)> = None;
    let mut same = false;
    let mut from = 0;
    while let Some(found) = text[from..].find(quote) {
        let at = from + found;
        let alike = alike(text[..at].chars().rev(), before.chars().rev())
            + alike(text[at + quote.len()..].chars(), after.chars());
        match best {
            Some((_, most)) if alike < most => {}
            Some((_, most)) if alike == most => same = true,
            _ => {
                best = Some((at, alike));
                same = false;
            }
        }
        from = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    match best {
        None => Place::Gone,
        Some(_) if same => Place::Many,
        Some((at, _)) => {
            let (left, right) = (&text[..at], &text[at + quote.len()..]);
            let same = quote.chars().count() >= LONG
                || beside(before, last(before, NEAR), left == before, |near| {
                    left.ends_with(near)
                })
                || beside(after, first(after, NEAR), right == after, |near| {
                    right.starts_with(near)
                });
            match same {
                true => Place::At(at..at + quote.len()),
                false => Place::Gone,
            }
        }
    }
}

/// Whether what stood on one side still does: `near` of it, or to the very end (`whole`) where it was short.
fn beside(all: &str, near: &str, whole: bool, stands: impl Fn(&str) -> bool) -> bool {
    whole || (all.chars().count() >= SOME && stands(near))
}

/// How many characters two stretches begin with alike, as a browser counts them.
fn alike(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
    a.zip(b)
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf16())
        .sum()
}

/// What stands around `at` in `text`, up to [`AROUND`] characters each way.
pub fn around(text: &str, at: &Range<usize>) -> (String, String) {
    (
        last(&text[..at.start], AROUND).to_owned(),
        text[at.end..].chars().take(AROUND).collect(),
    )
}

/// The first `most` characters of `text`.
fn first(text: &str, most: usize) -> &str {
    let to = text.char_indices().nth(most);
    to.map_or(text, |(at, _)| &text[..at])
}

/// The last `most` characters of `text`.
pub fn last(text: &str, most: usize) -> &str {
    let from = text.char_indices().rev().take(most).last();
    from.map_or("", |(at, _)| &text[at..])
}
