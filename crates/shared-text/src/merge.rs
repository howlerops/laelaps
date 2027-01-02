//! What changed between two wordings, and two wordings of one text put together.

use crate::{Change, Part, transform, units};

/// More steps than this between two wordings, and the middle is simply another text.
const MOST_STEPS: usize = 1500;

/// The change that makes `new` of `old`: by words, so that it touches what was reworded and leaves
/// the rest to whoever writes there now.
pub fn diff(old: &str, new: &str) -> Change {
    let (a, b) = (words(old), words(new));
    let len = |words: &[&str]| words.iter().map(|w| units(w)).sum::<usize>();
    let mut change = Change::new();
    match pairing(&a, &b) {
        Some(steps) => {
            for step in steps {
                match step {
                    Step::Keep(i) => change.keep(units(a[i])),
                    Step::Drop(i) => change.drop(units(a[i])),
                    Step::Put(i) => change.put(b[i]),
                };
            }
        }
        None => {
            let (head, tail) = ends(&a, &b);
            change.keep(len(&a[..head]));
            change.put(&b[head..b.len() - tail].concat());
            change.drop(len(&a[head..a.len() - tail]));
            change.keep(len(&a[a.len() - tail..]));
        }
    }
    change
}

/// How many parts two texts begin with alike, and how many of the others they end with alike.
fn ends(a: &[&str], b: &[&str]) -> (usize, usize) {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let most = a.len().min(b.len()) - head;
    let back = a.iter().rev().zip(b.iter().rev()).take(most);
    (head, back.take_while(|(x, y)| x == y).count())
}

/// The way from `a` to `b`, part by part; none when they have too little in common.
pub(crate) fn pairing(a: &[&str], b: &[&str]) -> Option<Vec<Step>> {
    let (head, tail) = ends(a, b);
    let middle = steps(&a[head..a.len() - tail], &b[head..b.len() - tail])?;
    let moved = middle.into_iter().map(|step| match step {
        Step::Keep(i) => Step::Keep(head + i),
        Step::Drop(i) => Step::Drop(head + i),
        Step::Put(i) => Step::Put(head + i),
    });
    let first = (0..head).map(Step::Keep);
    Some(
        first
            .chain(moved)
            .chain((a.len() - tail..a.len()).map(Step::Keep))
            .collect(),
    )
}

/// Words, runs of spaces, line ends and signs, one by one.
pub(crate) fn words(text: &str) -> Vec<&str> {
    let kind = |c: char| match c {
        '\n' => 0,
        c if c.is_whitespace() => 1,
        c if c.is_alphanumeric() => 2,
        _ => 3,
    };
    let mut out = Vec::new();
    let mut start = 0;
    let mut last = None;
    for (at, c) in text.char_indices() {
        let now = kind(c);
        if last.is_some_and(|last| last != now || now == 0 || now == 3) {
            out.push(&text[start..at]);
            start = at;
        }
        last = Some(now);
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

pub(crate) enum Step {
    Keep(usize),
    Drop(usize),
    Put(usize),
}

/// Myers' shortest way from `a` to `b`; none when it is longer than [`MOST_STEPS`].
fn steps(a: &[&str], b: &[&str]) -> Option<Vec<Step>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let most = ((n + m) as usize).min(MOST_STEPS);
    let mid = most as isize + 1;
    let mut far = vec![0isize; 2 * most + 3];
    let mut trail: Vec<Vec<isize>> = Vec::new();
    for d in 0..=most as isize {
        trail.push(far[(mid - d - 1) as usize..=(mid + d + 1) as usize].to_vec());
        for k in (-d..=d).step_by(2) {
            let (left, right) = (far[(mid + k - 1) as usize], far[(mid + k + 1) as usize]);
            let mut x = if k == -d || (k != d && left < right) {
                right
            } else {
                left + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            far[(mid + k) as usize] = x;
            if x >= n && y >= m {
                return Some(walk(&trail, n, m));
            }
        }
    }
    None
}

fn walk(trail: &[Vec<isize>], n: isize, m: isize) -> Vec<Step> {
    let mut out = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, far) in trail.iter().enumerate().rev() {
        let d = d as isize;
        let k = x - y;
        let at = |k: isize| far[(k + d + 1) as usize];
        let before = if k == -d || (k != d && at(k - 1) < at(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let (px, py) = if d == 0 {
            (0, 0)
        } else {
            (at(before), at(before) - before)
        };
        while x > px && y > py {
            x -= 1;
            y -= 1;
            out.push(Step::Keep(x as usize));
        }
        if d > 0 {
            if x == px {
                y -= 1;
                out.push(Step::Put(y as usize));
            } else {
                x -= 1;
                out.push(Step::Drop(x as usize));
            }
        }
    }
    out.reverse();
    out
}

/// `mine` and `theirs`, both written over `base`, as one text; none where they reworded the same
/// lines, so that whoever saves second looks again.
pub fn three_way(base: &str, mine: &str, theirs: &str) -> Option<String> {
    let (ours, other) = (diff(base, mine), diff(base, theirs));
    let (a, b) = (touched(base, &ours), touched(base, &other));
    if a.iter().any(|x| b.iter().any(|y| x.0 < y.1 && y.0 < x.1)) {
        return None;
    }
    let (_, ours) = transform(&other, &ours).ok()?;
    ours.apply(theirs).ok()
}

/// The lines of `base` that `change` touches, as stretches of units.
fn touched(base: &str, change: &Change) -> Vec<(usize, usize)> {
    // Where each line starts, and where the text ends, one past it so that two people who both write
    // on at the end count as one place.
    let mut starts = vec![0];
    let mut at = 0;
    for c in base.chars() {
        at += c.len_utf16();
        if c == '\n' {
            starts.push(at);
        }
    }
    starts.push(at + 1);
    let whole = |from: usize, to: usize| {
        let first = starts.partition_point(|s| *s <= from) - 1;
        let last = starts
            .partition_point(|s| *s < to.max(from + 1))
            .min(starts.len() - 1);
        (starts[first.min(starts.len() - 2)], starts[last])
    };
    let mut out = Vec::new();
    let mut at = 0;
    for part in change.parts() {
        match part {
            Part::Keep(n) => at += n,
            Part::Drop(n) => {
                out.push(whole(at, at + n));
                at += n;
            }
            Part::Put(_) => out.push(whole(at, at)),
        }
    }
    out
}
