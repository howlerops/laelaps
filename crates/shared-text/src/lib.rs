//! One text that several people write at once (IDEA-044).
//!
//! A [`Change`] says what becomes of a whole text, from its start to its end: keep so much, drop so
//! much, put this in. Two changes made to the same text at the same time go together with
//! [`transform`]: each is rewritten to come after the other, and both orders end in the same text.
//! Nobody's typing is dropped, and what two people put in at the same place stands side by side.
//!
//! One place decides the order (the page's room), so that is all there is to agree on. Lengths count
//! UTF-16 units, as a browser counts them, and never cut a character in two. `ui/together.ts` is the
//! same thing for the screens; `tests/pairs.json` holds both to the same answers.

use serde_json::Value;

mod merge;
mod place;
pub use merge::{diff, three_way};
pub use place::{AROUND, Place, around, follow, last, place};

/// A part of a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Keep(usize),
    Drop(usize),
    Put(String),
}

/// What becomes of a text. On the wire: a list of `n` (keep), `-n` (drop) and strings (put in).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Change(Vec<Part>);

/// A change that doesn't fit: not a change, or not one of this text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Misfit;

/// The length of `text` as a browser counts it.
pub fn units(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

impl Change {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn keep(&mut self, n: usize) -> &mut Self {
        match self.0.last_mut() {
            _ if n == 0 => {}
            Some(Part::Keep(had)) => *had += n,
            _ => self.0.push(Part::Keep(n)),
        }
        self
    }

    pub fn drop(&mut self, n: usize) -> &mut Self {
        match self.0.last_mut() {
            _ if n == 0 => {}
            Some(Part::Drop(had)) => *had += n,
            _ => self.0.push(Part::Drop(n)),
        }
        self
    }

    /// What goes in stands before what is dropped at the same place, so that equal changes are equal.
    pub fn put(&mut self, words: &str) -> &mut Self {
        if words.is_empty() {
            return self;
        }
        let at = match self.0.as_slice() {
            [.., Part::Drop(_)] => self.0.len() - 1,
            _ => self.0.len(),
        };
        match at.checked_sub(1).map(|i| &mut self.0[i]) {
            Some(Part::Put(had)) => had.push_str(words),
            _ => self.0.insert(at, Part::Put(words.to_owned())),
        }
        self
    }

    pub fn parts(&self) -> &[Part] {
        &self.0
    }

    /// Whether it leaves every text as it is.
    pub fn is_nothing(&self) -> bool {
        self.0.iter().all(|part| matches!(part, Part::Keep(_)))
    }

    /// The length of the text it is made for.
    pub fn from_len(&self) -> usize {
        self.0
            .iter()
            .map(|part| match part {
                Part::Keep(n) | Part::Drop(n) => *n,
                Part::Put(_) => 0,
            })
            .sum()
    }

    /// The length of the text it leaves.
    pub fn to_len(&self) -> usize {
        self.0
            .iter()
            .map(|part| match part {
                Part::Keep(n) => *n,
                Part::Drop(_) => 0,
                Part::Put(words) => units(words),
            })
            .sum()
    }

    /// Reads what a window sent. Lengths that add up past any page's fit nothing, and would only overflow
    /// the sums above (they are 32 bits wide in a Worker).
    pub fn from_json(value: &Value) -> Result<Self, Misfit> {
        const LONGEST: u64 = 1 << 24;
        let mut change = Self::new();
        let mut all = 0;
        for part in value.as_array().ok_or(Misfit)? {
            match part {
                Value::String(words) if !words.is_empty() => {
                    change.put(words);
                }
                Value::Number(n) => {
                    let n = n.as_i64().filter(|n| *n != 0).ok_or(Misfit)?;
                    all += n.unsigned_abs().min(LONGEST);
                    let length = usize::try_from(n.unsigned_abs()).map_err(|_| Misfit)?;
                    if all >= LONGEST {
                        return Err(Misfit);
                    }
                    if n > 0 {
                        change.keep(length);
                    } else {
                        change.drop(length);
                    }
                }
                _ => return Err(Misfit),
            }
        }
        Ok(change)
    }

    pub fn to_json(&self) -> Value {
        self.0
            .iter()
            .map(|part| match part {
                Part::Keep(n) => Value::from(*n),
                Part::Drop(n) => Value::from(-(*n as i64)),
                Part::Put(words) => Value::from(words.as_str()),
            })
            .collect()
    }

    /// The text after it.
    pub fn apply(&self, text: &str) -> Result<String, Misfit> {
        let mut rest = text;
        let mut out = String::with_capacity(text.len());
        for part in &self.0 {
            match part {
                Part::Keep(n) => {
                    let (kept, after) = cut(rest, *n)?;
                    out.push_str(kept);
                    rest = after;
                }
                Part::Drop(n) => rest = cut(rest, *n)?.1,
                Part::Put(words) => out.push_str(words),
            }
        }
        if rest.is_empty() {
            Ok(out)
        } else {
            Err(Misfit)
        }
    }
}

/// `text` cut after `n` units; never inside a character.
fn cut(text: &str, n: usize) -> Result<(&str, &str), Misfit> {
    let mut seen = 0;
    for (at, c) in text.char_indices() {
        if seen >= n {
            return if seen == n {
                Ok(text.split_at(at))
            } else {
                Err(Misfit)
            };
        }
        seen += c.len_utf16();
    }
    if seen == n {
        Ok((text, ""))
    } else {
        Err(Misfit)
    }
}

/// A change's parts, taken in pieces of any length.
struct Pieces<'a> {
    parts: std::slice::Iter<'a, Part>,
    now: Option<Part>,
}

impl<'a> Pieces<'a> {
    fn of(change: &'a Change) -> Self {
        let mut parts = change.0.iter();
        let now = parts.next().cloned();
        Self { parts, now }
    }

    fn next(&mut self) -> Option<Part> {
        std::mem::replace(&mut self.now, self.parts.next().cloned())
    }

    /// Takes `n` of what is left of a keep or a drop.
    fn take(&mut self, n: usize) {
        match &mut self.now {
            Some(Part::Keep(left) | Part::Drop(left)) if *left > n => *left -= n,
            _ => {
                self.next();
            }
        }
    }
}

/// `first` and `second`, made to the same text, each rewritten to come after the other:
/// `(first_after, second_after)`. Where both put something in at the same place, `first`'s stands
/// first.
pub fn transform(first: &Change, second: &Change) -> Result<(Change, Change), Misfit> {
    if first.from_len() != second.from_len() {
        return Err(Misfit);
    }
    let (mut a, mut b) = (Pieces::of(first), Pieces::of(second));
    let (mut a_after, mut b_after) = (Change::new(), Change::new());
    loop {
        if let Some(Part::Put(words)) = &a.now {
            a_after.put(words);
            b_after.keep(units(words));
            a.next();
            continue;
        }
        if let Some(Part::Put(words)) = &b.now {
            a_after.keep(units(words));
            b_after.put(words);
            b.next();
            continue;
        }
        let (n, a_keeps, b_keeps) = match (&a.now, &b.now) {
            (None, None) => return Ok((a_after, b_after)),
            (Some(x), Some(y)) => {
                let len = |part: &Part| match part {
                    Part::Keep(n) | Part::Drop(n) => *n,
                    Part::Put(_) => 0,
                };
                let keeps = |part: &Part| matches!(part, Part::Keep(_));
                (len(x).min(len(y)), keeps(x), keeps(y))
            }
            _ => return Err(Misfit),
        };
        match (a_keeps, b_keeps) {
            (true, true) => {
                a_after.keep(n);
                b_after.keep(n);
            }
            (false, true) => {
                a_after.drop(n);
            }
            (true, false) => {
                b_after.drop(n);
            }
            // Both dropped it: it is gone already.
            (false, false) => {}
        }
        a.take(n);
        b.take(n);
    }
}

/// `first` and then `second` as one change.
pub fn compose(first: &Change, second: &Change) -> Result<Change, Misfit> {
    if first.to_len() != second.from_len() {
        return Err(Misfit);
    }
    let (mut a, mut b) = (Pieces::of(first), Pieces::of(second));
    let mut out = Change::new();
    loop {
        if let Some(Part::Drop(n)) = a.now {
            out.drop(n);
            a.next();
            continue;
        }
        if let Some(Part::Put(words)) = &b.now {
            out.put(words);
            b.next();
            continue;
        }
        let (n, keeps) = match (&a.now, &b.now) {
            (None, None) => return Ok(out),
            (Some(Part::Keep(x)), Some(Part::Keep(y))) => ((*x).min(*y), true),
            (Some(Part::Keep(x)), Some(Part::Drop(y))) => ((*x).min(*y), false),
            (Some(Part::Put(words)), Some(part @ (Part::Keep(y) | Part::Drop(y)))) => {
                let n = units(words).min(*y);
                let keeps = matches!(part, Part::Keep(_));
                let (now, later) = cut(words, n)?;
                if keeps {
                    out.put(now);
                }
                let later = later.to_owned();
                if later.is_empty() {
                    a.next();
                } else {
                    a.now = Some(Part::Put(later));
                }
                b.take(n);
                continue;
            }
            _ => return Err(Misfit),
        };
        if keeps {
            out.keep(n);
        } else {
            out.drop(n);
        }
        a.take(n);
        b.take(n);
    }
}

/// Where a caret at `at` stands after `change`. What goes in right at it pushes it on, unless `stay`.
pub fn moved(at: usize, change: &Change, stay: bool) -> usize {
    let (mut old, mut new) = (0, 0);
    for part in &change.0 {
        match part {
            Part::Put(_) if old == at && stay => return new,
            Part::Put(words) => new += units(words),
            Part::Keep(n) if at < old + n => return new + (at - old),
            Part::Keep(n) => {
                old += n;
                new += n;
            }
            Part::Drop(n) if at < old + n => return new,
            Part::Drop(n) => old += n,
        }
    }
    new
}
