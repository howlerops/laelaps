//! Two people's typing always ends in the same text, whatever order it arrives in.

use serde_json::{Value, json};
use shared_text::{Change, Misfit, compose, diff, moved, three_way, transform, units};

/// A small generator that says the same thing every run.
struct Dice(u64);
impl Dice {
    fn upto(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % (n as u64 + 1)) as usize
    }
    fn words(&mut self, most: usize) -> String {
        const LETTERS: [char; 12] = [
            'a', 'b', 'c', ' ', '\n', 'é', '界', '😀', '#', '.', 'x', 'y',
        ];
        (0..self.upto(most))
            .map(|_| LETTERS[self.upto(11)])
            .collect()
    }
    fn change(&mut self, text: &str) -> Change {
        let mut change = Change::new();
        let mut chars = text.chars();
        loop {
            match self.upto(5) {
                0 => {
                    change.put(&self.words(4));
                }
                1 => {
                    let n = chars.by_ref().take(self.upto(4)).map(char::len_utf16).sum();
                    change.drop(n);
                }
                _ => {
                    let n: usize = chars.by_ref().take(self.upto(8)).map(char::len_utf16).sum();
                    change.keep(n);
                }
            }
            if chars.as_str().is_empty() {
                return change;
            }
        }
    }
}

#[test]
fn both_orders_end_in_the_same_text() {
    let mut dice = Dice(0x5eed);
    for round in 0..20_000 {
        let text = dice.words(40);
        let (a, b) = (dice.change(&text), dice.change(&text));
        let (a_after, b_after) = transform(&a, &b).unwrap();
        let one = b_after.apply(&a.apply(&text).unwrap()).unwrap();
        let other = a_after.apply(&b.apply(&text).unwrap()).unwrap();
        assert_eq!(one, other, "round {round}: {text:?} {a:?} {b:?}");

        let next = dice.change(&one);
        let whole = compose(&b_after, &next).unwrap();
        let after_a = a.apply(&text).unwrap();
        assert_eq!(
            whole.apply(&after_a).unwrap(),
            next.apply(&one).unwrap(),
            "round {round}"
        );
        assert_eq!(Change::from_json(&a.to_json()).unwrap(), a);

        let to = dice.words(40);
        assert_eq!(diff(&text, &to).apply(&text).unwrap(), to);
        for at in 0..=units(&text) {
            assert!(moved(at, &a, dice.upto(1) == 0) <= a.to_len());
        }
    }
}

#[test]
fn the_screens_get_the_same_answers() {
    let pairs: Value = serde_json::from_str(include_str!("pairs.json")).unwrap();
    let change = |v: &Value| Change::from_json(v).unwrap();
    for (i, p) in pairs.as_array().unwrap().iter().enumerate() {
        let text = p["text"].as_str().unwrap();
        let (a, b) = (change(&p["a"]), change(&p["b"]));
        let (a_after, b_after) = transform(&a, &b).unwrap();
        assert_eq!(
            json!([a_after.to_json(), b_after.to_json()]),
            json!([p["a_after"], p["b_after"]]),
            "{i}"
        );
        assert_eq!(
            b_after.apply(&a.apply(text).unwrap()).unwrap(),
            p["both"].as_str().unwrap(),
            "{i}"
        );
        assert_eq!(compose(&a, &b_after).unwrap().to_json(), p["whole"], "{i}");
        for (at, to) in p["moved"].as_array().unwrap().iter().enumerate() {
            assert_eq!(
                json!([moved(at, &a, false), moved(at, &a, true)]),
                *to,
                "{i} at {at}"
            );
        }
    }
}

/// Makes `tests/pairs.json` anew: `cargo test -p shared-text --test together write_pairs -- --ignored`.
#[test]
#[ignore = "writes tests/pairs.json"]
fn write_pairs() {
    let mut dice = Dice(0xfeed);
    let pairs: Vec<Value> = (0..120)
        .map(|_| {
            let text = dice.words(14);
            let (a, b) = (dice.change(&text), dice.change(&text));
            let (a_after, b_after) = transform(&a, &b).unwrap();
            let both = b_after.apply(&a.apply(&text).unwrap()).unwrap();
            let moves: Vec<Value> =
                (0..=units(&text)).map(|at| json!([moved(at, &a, false), moved(at, &a, true)])).collect();
            json!({ "text": text, "a": a.to_json(), "b": b.to_json(), "a_after": a_after.to_json(),
                "b_after": b_after.to_json(), "both": both, "whole": compose(&a, &b_after).unwrap().to_json(),
                "moved": moves })
        })
        .collect();
    let lines: Vec<String> = pairs.iter().map(Value::to_string).collect();
    std::fs::write("tests/pairs.json", format!("[\n{}\n]\n", lines.join(",\n"))).unwrap();
}

#[test]
fn a_change_that_does_not_fit_is_refused() {
    let change = |v: Value| Change::from_json(&v);
    // Lengths past any page's, one by one or together, or past what a number holds.
    for v in [
        json!([1 << 24]),
        json!([-(1_i64 << 40)]),
        json!([9_000_000, "a", 9_000_000]),
        json!([i64::MIN]),
    ] {
        assert_eq!(change(v), Err(Misfit));
    }
    for bad in [
        json!({}),
        json!([0]),
        json!([""]),
        json!([1.5]),
        json!([null]),
        json!([1e30]),
        json!([i64::MIN]),
    ] {
        assert_eq!(change(bad.clone()), Err(Misfit), "{bad}");
    }
    assert_eq!(change(json!([2])).unwrap().apply("abc"), Err(Misfit));
    assert_eq!(change(json!([4])).unwrap().apply("abc"), Err(Misfit));
    // Half of a character that a browser counts as two.
    assert_eq!(change(json!([1, "x", 1])).unwrap().apply("😀"), Err(Misfit));
}

#[test]
fn an_agents_wording_goes_beside_what_somebody_wrote_meanwhile() {
    let base = "# Lunch\n\nWe eat at noon.\n\n## Who\n\nTen people.\n";
    let mine = base.replace("Ten people.", "Ten people, two vegan.");
    let theirs = base.replace("at noon", "at one");
    let both = three_way(base, &mine, &theirs).unwrap();
    assert!(
        both.contains("at one") && both.contains("two vegan"),
        "{both}"
    );
    // The same line reworded by both: whoever comes second looks again.
    assert_eq!(
        three_way(base, &base.replace("noon", "half past"), &theirs),
        None
    );
    // Both wrote on at the end.
    assert_eq!(
        three_way(base, &format!("{base}One."), &format!("{base}Two.")),
        None
    );
    // The change is by words: it leaves the rest of the line to others.
    let one = diff("We eat at noon.", "We eat at one.");
    assert_eq!(one.to_json(), json!([10, "one", -4, 1]));
}
