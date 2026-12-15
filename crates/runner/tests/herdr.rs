//! OSC 7501 reports for Herdr (M7-005).

use runner::herdr::{BlockedOn, Report, State, state_for_event};

#[test]
fn working_report_matches_herdr_core_encoding() {
    let r = Report {
        state: State::Working,
        progress: Some(40),
        title: "Add health route",
        msg: "",
    };
    // title base64 of "Add health route"
    assert_eq!(
        r.encode(),
        "\x1b]7501;state=working:progress=40:app=sm:title=QWRkIGhlYWx0aCByb3V0ZQ==\x1b\\"
    );
}

#[test]
fn blocked_on_permission_carries_kind_and_message() {
    let r = Report {
        state: State::Blocked(BlockedOn::Permission),
        progress: None,
        title: "",
        msg: "Run cargo test?",
    };
    assert_eq!(
        r.encode(),
        "\x1b]7501;state=blocked:kind=permission:app=sm:msg=UnVuIGNhcmdvIHRlc3Q/\x1b\\"
    );
}

#[test]
fn progress_is_left_out_when_done_and_capped_at_100() {
    let done = Report {
        state: State::Done,
        progress: Some(100),
        title: "",
        msg: "",
    };
    assert_eq!(done.encode(), "\x1b]7501;state=done:app=sm\x1b\\");
    let over = Report {
        state: State::Working,
        progress: Some(250),
        title: "",
        msg: "",
    };
    assert!(over.encode().contains("progress=100"));
}

#[test]
fn base64_pads_like_the_standard_alphabet() {
    for (text, b64) in [
        ("a", "YQ=="),
        ("ab", "YWI="),
        ("abc", "YWJj"),
        ("é", "w6k="),
    ] {
        let r = Report {
            state: State::Idle,
            progress: None,
            title: text,
            msg: "",
        };
        assert!(r.encode().contains(&format!("title={b64}")), "{text}");
    }
}

#[test]
fn turn_events_map_to_states() {
    assert_eq!(state_for_event("RunStarted", None), Some(State::Working));
    assert_eq!(state_for_event("RunFinished", None), Some(State::Done));
    assert_eq!(state_for_event("RunError", None), Some(State::Error));
    assert_eq!(
        state_for_event("Interrupt", None),
        Some(State::Blocked(BlockedOn::Permission))
    );
    assert_eq!(
        state_for_event("Interrupt", Some("question")),
        Some(State::Blocked(BlockedOn::Question))
    );
    assert_eq!(
        state_for_event("InterruptResolved", None),
        Some(State::Working)
    );
    assert_eq!(state_for_event("TextMessageContent", None), None);
}
