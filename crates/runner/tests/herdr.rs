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

mod tracker {
    use protocol::acp;
    use protocol::mapping::acp_turn::{AcpTurnMapper, StartTask};
    use protocol::turn_event::{Actor, ActorKind, Envelope, ResolvedOutcome, format_timestamp};
    use runner::herdr::Tracker;

    const T0: u64 = 1_797_368_060_000;

    /// One turn with an approval, as the ACP mapper logs it.
    fn approval_turn() -> Vec<Envelope> {
        let ts = |i: u64| format_timestamp(T0 + i * 10);
        let mut m = AcpTurnMapper::with_sequential_ids("th_1");
        let mut log = m.start_task(StartTask::new("task_1"), &ts(1));
        let request: acp::RequestPermissionRequest = serde_json::from_value(serde_json::json!({
            "sessionId": "s1",
            "toolCall": {"toolCallId": "tc1", "title": "Run cargo test?", "kind": "execute", "status": "pending"},
            "options": [{"optionId": "allow_once", "name": "Allow once", "kind": "allow_once"}]
        }))
        .expect("request");
        log.extend(m.on_request_permission(&request, "int_1", &ts(100), &ts(2)));
        let user = Actor {
            kind: ActorKind::User,
            id: "u1".to_owned(),
            name: None,
            device_id: None,
        };
        log.extend(m.on_interrupt_resolved(
            "int_1",
            ResolvedOutcome::Selected {
                option_id: "allow_once".to_owned(),
            },
            user,
            &ts(3),
        ));
        log.extend(m.resume(&ts(4)));
        log.extend(m.on_prompt_response(acp::StopReason::EndTurn, &ts(5)));
        log
    }

    fn states(reports: &[String]) -> Vec<String> {
        reports
            .iter()
            .map(|r| {
                let fields = r
                    .trim_start_matches("\x1b]7501;")
                    .trim_end_matches("\x1b\\");
                fields
                    .split(':')
                    .filter(|f| f.starts_with("state=") || f.starts_with("kind="))
                    .collect::<Vec<_>>()
                    .join(":")
            })
            .collect()
    }

    #[test]
    fn a_turn_with_an_approval_goes_working_blocked_working_done() {
        let mut tracker = Tracker::new("sm · app");
        let mut reports = vec![tracker.start()];
        for envelope in approval_turn() {
            reports.extend(tracker.on_envelope(&envelope));
        }
        assert_eq!(
            states(&reports),
            [
                "state=idle",
                "state=working",
                "state=blocked:kind=permission",
                "state=working",
                "state=done"
            ]
        );
        // The blocked report says what waits: the approval's title, base64.
        assert!(
            reports[2].contains("msg=UnVuIGNhcmdvIHRlc3Q/"),
            "{}",
            reports[2]
        );
        assert!(reports.iter().all(|r| r.contains("app=sm")));
    }

    #[test]
    fn replaying_a_thread_reports_each_change_once() {
        let mut tracker = Tracker::new("sm");
        let turn = approval_turn();
        let first: Vec<String> = turn.iter().filter_map(|e| tracker.on_envelope(e)).collect();
        // A replay from seq 1 ends where the thread is; the first event changes done to working.
        let again: Vec<String> = turn.iter().filter_map(|e| tracker.on_envelope(e)).collect();
        assert_eq!(states(&first), states(&again));
    }

    #[test]
    fn an_error_reports_its_message() {
        let mut m = AcpTurnMapper::with_sequential_ids("th_1");
        let mut tracker = Tracker::new("sm");
        let mut log = m.start_task(StartTask::new("task_1"), &format_timestamp(T0));
        log.extend(m.on_error("harness_exited", "omp exited", &format_timestamp(T0 + 10)));
        let reports: Vec<String> = log.iter().filter_map(|e| tracker.on_envelope(e)).collect();
        assert_eq!(states(&reports), ["state=working", "state=error"]);
        assert!(reports[1].contains("msg="), "{}", reports[1]);
    }
}
