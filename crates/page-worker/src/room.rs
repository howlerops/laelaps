//! What a page's room keeps in its head (IDEA-044): the text as everybody has it, in what order the
//! changes came, and which version of the idea it last was. No clock, no socket and no database: the
//! Durable Object (`durable.rs`) has those.

use std::collections::VecDeque;

use serde_json::{Value, json};
use shared_text::{Change, diff, moved, transform};

/// Changes kept for those who are behind. Whoever is further behind reads the page anew.
pub const LOG_KEPT: usize = 500;

/// One change as it was taken, and where it came from: a resent one is known again.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub change: Change,
    pub from: String,
    pub n: u64,
}

/// Why a change isn't taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum No {
    /// It was made to a text the room no longer knows, or fits none: read the page anew.
    Behind,
    /// The page would be too long.
    TooLong,
}

/// What became of a change.
#[derive(Debug, Clone, PartialEq)]
pub struct Taken {
    pub rev: u64,
    /// What the others get; none for one that was here already.
    pub change: Option<Change>,
}

/// The text with one kind of line end, which is all that the box on the screen knows.
fn lines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Room {
    pub text: String,
    pub title: String,
    /// How many changes the text has had since the room opened.
    pub rev: u64,
    log: VecDeque<Entry>,
    /// The version of the idea the room last was the same as, and its words.
    pub base: i64,
    pub base_text: String,
    pub base_title: String,
}

/// The words a save sends, as they stood when it began.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub base: i64,
    pub title: String,
    pub text: String,
}

impl Room {
    pub fn open(version: i64, title: &str, text: &str) -> Self {
        let text = lines(text);
        Self {
            text: text.clone(),
            title: title.to_owned(),
            rev: 0,
            log: VecDeque::new(),
            base: version,
            base_text: text,
            base_title: title.to_owned(),
        }
    }

    /// The oldest text a change may still be made to.
    fn oldest(&self) -> u64 {
        self.rev - self.log.len() as u64
    }

    fn since(&self, rev: u64) -> Option<impl Iterator<Item = &Entry>> {
        let behind = self.rev.checked_sub(rev)?;
        let skip = self.log.len().checked_sub(usize::try_from(behind).ok()?)?;
        Some(self.log.iter().skip(skip))
    }

    pub fn take(&mut self, entry: Entry) {
        self.rev += 1;
        self.log.push_back(entry);
        if self.log.len() > LOG_KEPT {
            self.log.pop_front();
        }
    }

    /// Takes the `n`th change of `from`, made to the text after `rev` changes. `most` is how long a
    /// page may be, in bytes; one that is longer already may still get shorter.
    pub fn change(
        &mut self,
        from: &str,
        n: u64,
        rev: u64,
        change: &Value,
        most: usize,
    ) -> Result<Taken, No> {
        let newer = self.since(rev).ok_or(No::Behind)?;
        let mut mine = Change::from_json(change).map_err(|_| No::Behind)?;
        for (i, entry) in newer.enumerate() {
            if entry.from == from && entry.n == n {
                return Ok(Taken {
                    rev: rev + i as u64 + 1,
                    change: None,
                });
            }
            mine = transform(&entry.change, &mine).map_err(|_| No::Behind)?.1;
        }
        let text = mine.apply(&self.text).map_err(|_| No::Behind)?;
        if text.len() > most && text.len() > self.text.len() {
            return Err(No::TooLong);
        }
        self.text = text;
        self.take(Entry {
            change: mine.clone(),
            from: from.to_owned(),
            n,
        });
        Ok(Taken {
            rev: self.rev,
            change: Some(mine),
        })
    }

    /// Where a caret or a selection stands now that stood at `at` after `rev` changes.
    pub fn stands(&self, at: (usize, usize), rev: u64) -> Option<(usize, usize)> {
        let mut now = at;
        for entry in self.since(rev)? {
            now = (
                moved(now.0, &entry.change, false),
                moved(now.1, &entry.change, false),
            );
        }
        let end = shared_text::units(&self.text);
        Some((now.0.min(end), now.1.min(end)))
    }

    /// The words that aren't a version of the idea yet.
    pub fn unsaved(&self) -> Option<Draft> {
        (self.text != self.base_text || self.title != self.base_title).then(|| Draft {
            base: self.base,
            title: self.title.clone(),
            text: self.text.clone(),
        })
    }

    /// `draft` is version `version` of the idea now. What was typed since isn't saved yet.
    pub fn saved(&mut self, version: i64, draft: Draft) {
        self.base = version;
        self.base_text = draft.text;
        self.base_title = draft.title;
    }

    /// The idea was saved somewhere else: an agent wrote on it, somebody went back to an older wording.
    /// What that changed goes into the text, beside what people are typing. Answers what changed here.
    pub fn merge(&mut self, version: i64, title: &str, text: &str) -> (Option<Change>, bool) {
        let text = lines(text);
        let ours = diff(&self.base_text, &self.text);
        let theirs = diff(&self.base_text, &text);
        let change = match transform(&ours, &theirs) {
            Ok((_, theirs)) if !theirs.is_nothing() => {
                theirs.apply(&self.text).ok().map(|now| (now, theirs))
            }
            _ => None,
        };
        let change = change.map(|(now, change)| {
            self.text = now;
            self.take(Entry {
                change: change.clone(),
                from: String::new(),
                n: 0,
            });
            change
        });
        let titled = self.title == self.base_title && self.title != title;
        if titled {
            self.title = title.to_owned();
        }
        self.base = version;
        self.base_text = text;
        self.base_title = title.to_owned();
        (change, titled)
    }

    /// What a window that was away since `rev` missed, in order; its own changes say their `n`. None when
    /// that is too long ago.
    pub fn missed(&self, window: &str, rev: u64) -> Option<Vec<Value>> {
        let entries = self.since(rev)?.enumerate();
        Some(
            entries
                .map(|(i, entry)| match entry.from == window {
                    true => json!({ "t": "took", "rev": rev + i as u64 + 1, "n": entry.n }),
                    false => json!({ "t": "change", "rev": rev + i as u64 + 1, "change": entry.change.to_json() }),
                })
                .collect(),
        )
    }

    pub fn page_json(&self) -> Value {
        json!({ "rev": self.rev, "text": self.text, "title": self.title, "version": self.base,
            "saved": self.unsaved().is_none() })
    }

    /// The room without its log, for storage.
    pub fn kept_json(&self) -> Value {
        json!({ "rev": self.rev, "text": self.text, "title": self.title, "base": self.base,
            "base_text": self.base_text, "base_title": self.base_title })
    }

    /// The room as it was stored, with `log` the changes up to its `rev`.
    pub fn from_kept(kept: &Value, log: Vec<Entry>) -> Option<Self> {
        let field = |name: &str| kept[name].as_str().map(str::to_owned);
        Some(Self {
            text: field("text")?,
            title: field("title")?,
            rev: kept["rev"].as_u64()?,
            log: log.into(),
            base: kept["base"].as_i64()?,
            base_text: field("base_text")?,
            base_title: field("base_title")?,
        })
    }

    /// Takes a stored change again, as it was taken the first time.
    pub fn replay(&mut self, entry: Entry) -> bool {
        match entry.change.apply(&self.text) {
            Ok(text) => {
                self.text = text;
                self.take(entry);
                true
            }
            Err(_) => false,
        }
    }

    pub fn behind(&self, rev: u64) -> bool {
        rev > self.rev || rev < self.oldest()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOST: usize = 1000;

    #[test]
    fn a_page_with_other_line_ends_is_no_new_version_until_somebody_writes() {
        let mut room = Room::open(1, "Lunch", "We eat.\r\nAt noon.\r");
        assert_eq!(room.text, "We eat.\nAt noon.\n");
        assert!(room.unsaved().is_none());
        let (change, _) = room.merge(2, "Lunch", "We eat.\r\nAt one.\r");
        assert_eq!(room.text, "We eat.\nAt one.\n");
        assert!(change.is_some() && room.unsaved().is_none());
    }

    #[test]
    fn two_people_type_at_once_and_a_resent_change_is_taken_once() {
        let mut room = Room::open(3, "Lunch", "We eat.");
        let kim = room
            .change("kim", 1, 0, &json!([6, " at noon", 1]), MOST)
            .unwrap();
        assert_eq!((kim.rev, room.text.as_str()), (1, "We eat at noon."));
        // Sam typed at the same time, over the text before Kim's.
        let sam = room
            .change("sam", 1, 0, &json!(["Lunch. ", 7]), MOST)
            .unwrap();
        assert_eq!(sam.change.unwrap().to_json(), json!(["Lunch. ", 15]));
        assert_eq!(room.text, "Lunch. We eat at noon.");
        // Kim's answer was lost, so it comes again.
        let again = room
            .change("kim", 1, 0, &json!([6, " at noon", 1]), MOST)
            .unwrap();
        assert_eq!(
            again,
            Taken {
                rev: 1,
                change: None
            }
        );
        assert_eq!((room.rev, room.stands((6, 6), 0)), (2, Some((21, 21))));
        // Kim comes back, having heard of nothing since the page was opened.
        let missed = json!([
            { "t": "took", "rev": 1, "n": 1 },
            { "t": "change", "rev": 2, "change": ["Lunch. ", 15] },
        ]);
        assert_eq!(room.missed("kim", 0).map(Value::from), Some(missed));
        assert_eq!(
            (room.missed("kim", 2), room.missed("kim", 3)),
            (Some(Vec::new()), None)
        );
    }

    #[test]
    fn a_change_of_another_text_and_a_page_too_long_are_refused() {
        let mut room = Room::open(1, "T", "abc");
        for (rev, change) in [
            (1, json!([3])),
            (0, json!([4])),
            (0, json!("abc")),
            (0, json!([0])),
        ] {
            assert_eq!(
                room.change("kim", 1, rev, &change, MOST),
                Err(No::Behind),
                "{change}"
            );
        }
        assert_eq!(
            room.change("kim", 1, 0, &json!([3, "x".repeat(MOST)]), MOST),
            Err(No::TooLong)
        );
        assert_eq!((room.rev, room.text.as_str()), (0, "abc"));
        for n in 0..LOG_KEPT as u64 + 1 {
            room.change("kim", n, n, &json!(["x", 3 + n]), 10_000)
                .unwrap();
        }
        assert!(room.behind(0) && !room.behind(1));
        assert_eq!(
            room.change("sam", 1, 0, &json!([3, "y"]), 10_000),
            Err(No::Behind)
        );
    }

    #[test]
    fn an_agents_page_goes_into_what_is_being_typed() {
        let first = "# Lunch\n\nWe eat at noon.\n\n## Who\n\nTen people.\n";
        let mut room = Room::open(3, "Lunch", first);
        let end = shared_text::units(first);
        room.change("kim", 1, 0, &json!([end, "\nBring a co"]), MOST)
            .unwrap();
        assert!(room.unsaved().is_some());
        let (change, titled) = room.merge(
            4,
            "A long lunch",
            &first.replace("Ten people", "Ten people, two vegan"),
        );
        assert!(change.is_some() && titled);
        assert_eq!(
            room.text,
            "# Lunch\n\nWe eat at noon.\n\n## Who\n\nTen people, two vegan.\n\nBring a co"
        );
        assert_eq!((room.base, room.title.as_str()), (4, "A long lunch"));
        // Kim types on, over the text before that.
        room.change("kim", 2, 1, &json!([end + 11, "at."]), MOST)
            .unwrap();
        assert!(room.text.ends_with("Bring a coat."));
        // Saved while somebody types on: only what came later is unsaved.
        let draft = room.unsaved().unwrap();
        room.change(
            "sam",
            1,
            3,
            &json!(["!", shared_text::units(&draft.text)]),
            MOST,
        )
        .unwrap();
        room.saved(5, draft.clone());
        assert_eq!(room.unsaved().unwrap().base, 5);
        // The same words again change nothing.
        assert_eq!(room.merge(6, "A long lunch", &draft.text), (None, false));
        assert!(room.text.starts_with('!'));
    }

    #[test]
    fn a_room_comes_back_from_storage_as_it_was() {
        let mut room = Room::open(3, "Lunch", "We eat.");
        let kept = room.kept_json();
        let mut log = Vec::new();
        for (n, change) in [json!([6, " now", 1]), json!([11, "!"])].iter().enumerate() {
            let taken = room
                .change("kim", n as u64, n as u64, change, MOST)
                .unwrap();
            log.push(Entry {
                change: taken.change.unwrap(),
                from: "kim".into(),
                n: n as u64,
            });
        }
        let mut again = Room::from_kept(&kept, Vec::new()).unwrap();
        assert!(log.into_iter().all(|entry| again.replay(entry)));
        assert_eq!(again, room);
    }
}
