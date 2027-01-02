//! Words that somebody pointed at are followed through what became of the text, and no others are taken
//! for them.

use shared_text::{AROUND, Place, around, follow, last, place};

/// Where `[words]` of `old` are in `new`, marked the same way.
fn now(old: &str, new: &str) -> Option<String> {
    let at = old.find('[').unwrap()..old.find(']').unwrap() - 1;
    let old = old.replace(['[', ']'], "");
    let there = follow(&old, &at, new)?;
    assert_eq!(new[there.clone()], old[at]);
    Some(format!(
        "{}[{}]{}",
        &new[..there.start],
        &new[there.clone()],
        &new[there.end..]
    ))
}

#[test]
fn words_are_followed_to_where_they_are_now() {
    for (why, old, new) in [
        ("nothing changed", "- [Bread]\n", "- [Bread]\n"),
        (
            "lines before and after it",
            "- Soup\n- [Bread]\n",
            "- Bread soup\n- Salad\n- [Bread]\n- Tea\n",
        ),
        (
            "the line goes on",
            "We eat [at noon].",
            "We eat [at noon], or later.",
        ),
        (
            "words before it in its line",
            "We all eat [at noon] there.",
            "Today we all eat [at noon] there.",
        ),
        (
            "another change in the same line",
            "They sell bread [early] in town.",
            "They sell **rye** bread [early] in town.",
        ),
        (
            "a part of a word",
            "For ba[ke]rs here\n",
            "New\nFor ba[ke]rs here\n",
        ),
        (
            "several lines",
            "# A\n[one\n\ntwo] x\n",
            "Hi\n\n# A\n[one\n\ntwo] x\n",
        ),
        (
            "letters of more than a byte",
            "ünd [größe] 😀\n",
            "😀\n\nünd [größe] 😀\n",
        ),
        (
            "a template that stands there twice",
            "# A\n- Status: open\n- Owner: nobody\n# B\n- Status: [open]\n- Owner: nobody\n",
            "# A\n- Status: closed\n- Owner: nobody\n# B\n- Status: [open]\n- Owner: nobody\n",
        ),
        (
            "long enough to be known where it went",
            "- [They sell bread early, and cakes at noon too]\n- Tea\n- Salt\n",
            "- Tea\n- Salt\n- [They sell bread early, and cakes at noon too]\n",
        ),
        (
            "two sections changed places, and the other one was reworded",
            "## Beta\n- Status: open\n\n## Alpha\n- Status: [open]\n\n## Notes\nnone\n",
            "## Alpha\n- Status: [open]\n\n## Beta\n- Status: **open**\n\n## Notes\nnone\n",
        ),
        (
            "the end of the text got a line end",
            "For [bakers]",
            "For [bakers]\n",
        ),
    ] {
        assert_eq!(
            now(old, &new.replace(['[', ']'], "")).as_deref(),
            Some(new),
            "{why}"
        );
    }
}

#[test]
fn others_that_read_the_same_are_never_taken_for_them() {
    let long = "We open at seven every day, and we close at noon.";
    for (why, old, new) in [
        ("its line was deleted at the end", "- Price: yes\n- Ship: [yes]\n".to_owned(), "- Price: yes\n".to_owned()),
        ("its line was deleted at the start", "- [yes], for bread\n- yes, for cake\n".into(), "- yes, for cake\n".into()),
        ("its line was reworded", "- Price: [yes]\n- Ship: yes\n".into(), "- Price: maybe\n- Ship: yes\n".into()),
        ("another line stands in its place", "- Ship: [yes]\n".into(), "- Colour: yes\n".into()),
        ("long words that stood there twice", format!("# Bread\n{long}\n# Cake\n[{long}]\n"), format!("# Bread\n{long}\n# Cake\nClosed.\n")),
        ("a template filled in", "# A\n- Status: open\n- Owner: nobody yet, ask around\n# B\n- Status: [open]\n- Owner: nobody yet, ask around\n".into(),
         "# A\n- Status: open\n- Owner: nobody yet, ask around\n# B\n- Status: closed\n- Owner: nobody yet, ask around\n".into()),
        ("both lines of it went", "a\n[b\nc]\nd\n".into(), "a\nd\nb c\n".into()),
        ("a word went in between", "we [eat bread] here at noon".into(), "we eat rye bread here at noon".into()),
        ("two sections changed places", "## Beta\n- Owner: Bob\n- Status: open\n\n## Alpha\n- Owner: Ann\n- Status: [open]\n\n## Notes\nnone\n".into(),
         "## Alpha\n- Owner: Ann\n- Status: open\n\n## Beta\n- Owner: Bob\n- Status: open\n\n## Notes\nnone\n".into()),
        ("two parts of a line changed places", "Ann pays 5, Bob pays [5]".into(), "Bob pays 5, Ann pays 5".into()),
        ("the list moved up", "- Task one is due Friday: [yes]\n- Task two is due Friday: yes\n".into(),
         "- Task two is due Friday: yes, sure\n- Task three is due Friday: yes\n".into()),
        ("a copy came in before it", "# A\n- [yes]\n".into(), "# A\n- yes\n- Tea\n- yes\n".into()),
    ] {
        assert_eq!(now(&old, &new), None, "{why}");
    }
    // Bold now, and still itself.
    let (old, new) = (
        "# A\n- Status: open\n# B\n- Status: [open]\n",
        "# A\n- Status: open\n# B\n- Status: **open**\n",
    );
    assert_eq!(
        now(old, new).as_deref(),
        Some("# A\n- Status: open\n# B\n- Status: **[open]**\n")
    );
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

    assert_eq!(
        place("- yes\n- yes\n", "yes", "- ", "\n- yes\n"),
        Place::At(2..5)
    );
    // It was the whole text, or its start, and is not now.
    assert_eq!(place("- Ship: no\n- yes\n", "yes", "- ", "\n"), Place::Gone);
    assert_eq!(place("You know it", "no", "", ""), Place::Gone);
    assert_eq!(place("yes", "", "", ""), Place::Gone);
    let twice = text.repeat(2);
    assert_eq!(place(&twice, "here", &before, &after), Place::Many);
    // Long runs of the same letter are no reason to wait.
    let (page, quote) = ("a".repeat(256 * 1024), "a".repeat(64 * 1024));
    assert_eq!(
        place(&page, &quote, &page[..AROUND], &page[..AROUND]),
        Place::Many
    );
    assert_eq!(follow(&page, &(0..quote.len()), &page[1..]), None);
}
