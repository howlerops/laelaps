//! Words that somebody pointed at are found again, here and on the screens (`ui/tests/places.test.ts`).

use serde_json::{Value, json};
use shared_text::{AROUND, Place, around, last, place, units};

#[test]
fn words_are_found_where_the_screens_find_them() {
    let all: Vec<Value> = serde_json::from_str(include_str!("places.json")).unwrap();
    for one in &all {
        let field = |name: &str| one[name].as_str().unwrap();
        let text = field("text");
        let found = place(text, field("quote"), field("before"), field("after"));
        let said = match &found {
            Place::At(at) => json!([units(&text[..at.start]), units(&text[..at.end])]),
            _ => Value::Null,
        };
        assert_eq!(said, one["at"], "{}", field("why"));
        assert_eq!(
            found == Place::Many,
            one["many"] == true,
            "{}",
            field("why")
        );
    }
}

#[test]
fn what_stands_around_words_leads_back_to_them() {
    let text = "ünd ".repeat(AROUND) + "here" + &" ünd".repeat(AROUND);
    let at = text.find("here").unwrap();
    let (before, after) = around(&text, &(at..at + 4));
    assert_eq!(before.chars().count(), AROUND);
    assert_eq!(after.chars().count(), AROUND);
    assert_eq!(place(&text, "here", &before, &after), Place::At(at..at + 4));
    assert_eq!(around("here", &(0..4)), (String::new(), String::new()));
    assert_eq!(last("abc", 2), "bc");
    assert_eq!(last("abc", 9), "abc");
}
