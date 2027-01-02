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

/// Where `text` says `quote` with exactly `before` before it and `after` after it. What is shorter than
/// [`AROUND`] may have been cut short by the start or the end of the text, which then tells two apart.
pub fn place(text: &str, quote: &str, before: &str, after: &str) -> Place {
    if quote.is_empty() {
        return Place::Gone;
    }
    let all = every(text, &[before, quote, after].concat());
    let whole = |around: &str| around.chars().count() < AROUND;
    let size = before.len() + quote.len() + after.len();
    let edges: Vec<usize> = all
        .iter()
        .copied()
        .filter(|at| (!whole(before) || *at == 0) && (!whole(after) || at + size == text.len()))
        .collect();
    match (&all[..], &edges[..]) {
        ([], _) => Place::Gone,
        ([at], _) | (_, [at]) => {
            let at = at + before.len();
            Place::At(at..at + quote.len())
        }
        _ => Place::Many,
    }
}

/// Where the words at `at` in `old` are in `new`, which came of it; none when somebody changed or deleted
/// them, or when that can't be told for sure.
pub fn follow(old: &str, at: &Range<usize>, new: &str) -> Option<Range<usize>> {
    along(old, at, new).or_else(|| {
        let quote = &old[at.clone()];
        if quote.chars().count() < LONG || every(old, quote).len() != 1 {
            return None;
        }
        match every(new, quote)[..] {
            [at] => Some(at..at + quote.len()),
            _ => None,
        }
    })
}

/// Line by line: the same lines still stand there, or one line was reworded beside the words.
fn along(old: &str, at: &Range<usize>, new: &str) -> Option<Range<usize>> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split('\n').collect(), new.split('\n').collect());
    let (from, to) = (starts(&a, 1), starts(&b, 1));
    let line = |at: usize| from.partition_point(|start| *start <= at) - 1;
    let (first, last) = (line(at.start), line(at.end));
    let now = lines(&pairing(&a, &b)?, a.len());
    if let Some((there, true)) = now[first]
        && (first..=last).all(|n| now[n] == Some((there + n - first, true)))
    {
        let start = to[there] + at.start - from[first];
        return Some(start..start + at.len());
    }
    let (there, _) = now[first].filter(|_| first == last)?;
    let within = at.start - from[first]..at.end - from[first];
    let start = to[there] + beside(a[first], &within, b[there])?;
    Some(start..start + at.len())
}

/// What became of each line: the one it is now, and whether it says the same. Lines that were reworded in
/// place are as many as before.
fn lines(steps: &[Step], all: usize) -> Vec<Option<(usize, bool)>> {
    let mut now = vec![None; all];
    let (mut old, mut new) = (0, 0);
    let (mut dropped, mut put) = (0, 0);
    for step in steps.iter().map(Some).chain([None]) {
        match step {
            Some(Step::Drop(_)) => dropped += 1,
            Some(Step::Put(_)) => put += 1,
            _ => {
                if dropped == put {
                    for n in 0..dropped {
                        now[old + n] = Some((new + n, false));
                    }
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
    let kept = |n: usize| now[n].filter(|(_, same)| *same).map(|(there, _)| there);
    let (mut first, mut next) = (None, 0);
    let (mut rest, mut stayed) = (0, 0);
    for (n, word) in a.iter().enumerate() {
        if from[n] < at.end && from[n] + word.len() > at.start {
            let there = kept(n)?;
            match first {
                None => first = Some(to[there] + at.start - from[n]),
                Some(_) if there != next => return None,
                Some(_) => {}
            }
            next = there + 1;
        } else {
            let letters = word.chars().filter(|c| c.is_alphanumeric()).count();
            rest += letters;
            stayed += kept(n).map_or(0, |_| letters);
        }
    }
    first.filter(|_| rest == 0 || stayed * 2 > rest)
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

/// Everywhere that `text` says `words`, also where two share some.
fn every(text: &str, words: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(found) = text[from..].find(words) {
        let at = from + found;
        out.push(at);
        match text[at..].chars().next() {
            Some(c) => from = at + c.len_utf8(),
            None => break,
        }
    }
    out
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
