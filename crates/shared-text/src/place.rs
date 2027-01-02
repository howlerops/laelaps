//! Words that somebody pointed at in a text that goes on changing (IDEA-046): a suggested change would reword
//! them. Where they were is told by what stood around them, and where they are now by what became of that
//! text since, so words elsewhere that only read the same are never taken for them. The screens, which have
//! no older text at hand, mark the likeliest place (`ui/places.ts`) and change nothing by it.

use std::ops::Range;

use crate::merge::{Step, pairing, words};

/// Most characters kept of what stands before the words, and of what stands after them.
pub const AROUND: usize = 120;

/// Words this long that a text says once are known by themselves, also where somebody moved them.
const LONG: usize = 40;

/// Where the words are, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    At(Range<usize>),
    /// In several places that look the same from here.
    Many,
    Gone,
}

/// Where `text` says `quote` with exactly `before` before it and `after` after it: [`AROUND`] characters, or
/// fewer where the text begins or ends there.
pub fn place(text: &str, quote: &str, before: &str, after: &str) -> Place {
    if quote.is_empty() {
        return Place::Gone;
    }
    let all = [before, quote, after].concat();
    let whole = |around: &str| around.chars().count() < AROUND;
    let found = match (whole(before), whole(after)) {
        (true, true) => (text == all).then_some(0),
        (true, false) => text.starts_with(&all).then_some(0),
        (false, true) => text.ends_with(&all).then(|| text.len() - all.len()),
        (false, false) => match once(text, &all) {
            Ok(found) => found,
            Err(Twice) => return Place::Many,
        },
    };
    match found.map(|at| at + before.len()) {
        Some(at) => Place::At(at..at + quote.len()),
        None => Place::Gone,
    }
}

/// Where the words at `at` in `old` are in `new`, which came of it; none when somebody changed or deleted
/// them, or when that can't be told for sure.
pub fn follow(old: &str, at: &Range<usize>, new: &str) -> Option<Range<usize>> {
    along(old, at, new).or_else(|| {
        let quote = &old[at.clone()];
        if quote.chars().count() < LONG || !matches!(once(old, quote), Ok(Some(_))) {
            return None;
        }
        let at = once(new, quote).ok()??;
        Some(at..at + quote.len())
    })
}

/// Line by line: the same lines still stand there, or one line was reworded beside the words.
fn along(old: &str, at: &Range<usize>, new: &str) -> Option<Range<usize>> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split('\n').collect(), new.split('\n').collect());
    let (from, to) = (starts(&a, 1), starts(&b, 1));
    let line = |at: usize| from.partition_point(|start| *start <= at) - 1;
    let (first, last) = (line(at.start), line(at.end));
    let now = lines(&pairing(&a, &b)?, a.len());
    if let Some((there, true)) = now[first] {
        if !stand(&a, &b, &now, first..last + 1) {
            return None;
        }
        let start = to[there] + at.start - from[first];
        return Some(start..start + at.len());
    }
    let (there, _) = now[first].filter(|_| first == last)?;
    if !known(&a, &b, &now, &(first..last + 1), there) {
        return None;
    }
    let within = at.start - from[first]..at.end - from[first];
    let start = to[there] + beside(a[first], &within, b[there])?;
    Some(start..start + at.len())
}

/// Whether the parts `some` of `a` stand in `b` as they did, side by side, and are themselves: no more of
/// them read the same than did, and where others do, they are [`known`].
fn stand(a: &[&str], b: &[&str], now: &[Now], some: Range<usize>) -> bool {
    let Some((there, true)) = now[some.start] else {
        return false;
    };
    if some
        .clone()
        .any(|n| now[n] != Some((there + n - some.start, true)))
    {
        return false;
    }
    let words = &a[some.clone()];
    let (then, today) = (count(a, words), count(b, words));
    today <= then && (then == 1 || known(a, b, now, &some, there))
}

fn count(all: &[&str], words: &[&str]) -> usize {
    all.windows(words.len()).filter(|w| *w == words).count()
}

/// People know which of several they look at by the nearest part before it that stands there once, or else
/// the nearest one after it. Whether that one still stands by `some`, which are at `there` now, with no
/// others that read the same come in between.
fn known(a: &[&str], b: &[&str], now: &[Now], some: &Range<usize>, there: usize) -> bool {
    let words = &a[some.clone()];
    let alone = |n: &usize| a[*n].contains(char::is_alphanumeric) && count(a, &a[*n..n + 1]) == 1;
    let before = (0..some.start).rev().find(alone);
    let Some(one) = before.or_else(|| (some.end..a.len()).find(alone)) else {
        return count(a, words) == 1;
    };
    let Some((by, true)) = now[one] else {
        return false;
    };
    let between = |from: usize, to: usize| from.min(to)..from.max(to);
    count(&b[between(by, there)], words) <= count(&a[between(one, some.start)], words)
}

/// Where a part is now, and whether it says the same.
type Now = Option<(usize, bool)>;

/// What became of each part. One between two others that stayed was reworded there; of several nobody can
/// say which is which.
fn lines(steps: &[Step], all: usize) -> Vec<Now> {
    let mut now = vec![None; all];
    let (mut old, mut new) = (0, 0);
    let (mut dropped, mut put) = (0, 0);
    for step in steps.iter().map(Some).chain([None]) {
        match step {
            Some(Step::Drop(_)) => dropped += 1,
            Some(Step::Put(_)) => put += 1,
            _ => {
                if dropped == 1 && put == 1 {
                    now[old] = Some((new, false));
                }
                (old, new) = (old + dropped, new + put);
                (dropped, put) = (0, 0);
                if step.is_some() {
                    now[old] = Some((new, true));
                    (old, new) = (old + 1, new + 1);
                }
            }
        }
    }
    now
}

/// Where the words at `at` in a line start, in what the line says now: they stand there untouched, and so
/// does most of the rest of the line, or it is another line.
fn beside(old: &str, at: &Range<usize>, new: &str) -> Option<usize> {
    let (a, b) = (words(old), words(new));
    let (from, to) = (starts(&a, 0), starts(&b, 0));
    let now = lines(&pairing(&a, &b)?, a.len());
    let mut some = a.len()..0;
    let (mut rest, mut stayed) = (0, 0);
    for (n, word) in a.iter().enumerate() {
        if from[n] < at.end && from[n] + word.len() > at.start {
            some = some.start.min(n)..n + 1;
        } else {
            let letters = word.chars().filter(|c| c.is_alphanumeric()).count();
            rest += letters;
            stayed += now[n].filter(|(_, same)| *same).map_or(0, |_| letters);
        }
    }
    if some.is_empty() || !stand(&a, &b, &now, some.clone()) || (rest > 0 && stayed * 2 <= rest) {
        return None;
    }
    now[some.start].map(|(there, _)| to[there] + at.start - from[some.start])
}

/// Where each part starts, with `gap` bytes between two.
fn starts(parts: &[&str], gap: usize) -> Vec<usize> {
    let mut at = 0;
    let next = |part: &&str| {
        let start = at;
        at += part.len() + gap;
        start
    };
    parts.iter().map(next).collect()
}

struct Twice;

/// Where `text` says `words`, when it does so no more than once.
fn once(text: &str, words: &str) -> Result<Option<usize>, Twice> {
    let Some(at) = text.find(words) else {
        return Ok(None);
    };
    let next = at + text[at..].chars().next().map_or(1, char::len_utf8);
    match text.get(next..).is_some_and(|rest| rest.contains(words)) {
        true => Err(Twice),
        false => Ok(Some(at)),
    }
}

/// What stands around `at` in `text`, up to [`AROUND`] characters each way.
pub fn around(text: &str, at: &Range<usize>) -> (String, String) {
    (
        last(&text[..at.start], AROUND).to_owned(),
        text[at.end..].chars().take(AROUND).collect(),
    )
}

/// The last `most` characters of `text`.
pub fn last(text: &str, most: usize) -> &str {
    let from = text.char_indices().rev().take(most).last();
    from.map_or("", |(at, _)| &text[at..])
}
