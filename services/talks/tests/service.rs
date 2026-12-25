//! The service against a stand-in for the hub, with a stand-in for the model.
#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use talks::engine::{Engine, EngineError, Segment};
use talks::job::{Job, Report, Why};
use talks::reader::Part;
use talks::service::{Settings, run};
use talks::sign::{Key, Purpose, SIGNATURE_HEADER, TIME_HEADER};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

const SECRET: &str = "a key for tests, 32 bytes or more";

fn key() -> Key {
    Key::new(SECRET).unwrap()
}

fn now() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.unwrap().as_secs()
}

/// Says how much sound it was given and how loud its middle is, so two readings can be compared.
#[derive(Default)]
struct StandIn {
    slow: Duration,
    broken: bool,
}

impl Engine for StandIn {
    fn hear(&self, samples: &[f32]) -> Result<Vec<Segment>, EngineError> {
        std::thread::sleep(self.slow);
        if self.broken {
            return Err(EngineError("broken".into()));
        }
        let middle = samples.get(samples.len() / 2).copied().unwrap_or(0.0);
        Ok(vec![Segment {
            start_ms: 0,
            end_ms: 1_000,
            text: format!("{} samples, {middle}", samples.len()),
        }])
    }
}

/// The hub: hands out one recording and keeps the reports it takes.
#[derive(Clone)]
struct Hub {
    address: String,
    recording: Arc<Vec<u8>>,
    fetched: Arc<AtomicUsize>,
    reports: watch::Sender<Vec<Report>>,
    /// Answers to give instead of taking a report, one each.
    refuse: Arc<Mutex<Vec<StatusCode>>>,
}

impl Hub {
    async fn start(recording: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub = Hub {
            address: format!("http://{}", listener.local_addr().unwrap()),
            recording: Arc::new(recording),
            fetched: Arc::default(),
            reports: watch::Sender::default(),
            refuse: Arc::default(),
        };
        let router = Router::new()
            .route("/recording", get(Self::hand_over))
            .route("/reports", post(Self::take_report))
            .with_state(hub.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        hub
    }

    async fn hand_over(State(hub): State<Hub>) -> Vec<u8> {
        hub.fetched.fetch_add(1, Ordering::SeqCst);
        hub.recording.to_vec()
    }

    async fn take_report(State(hub): State<Hub>, headers: HeaderMap, body: Bytes) -> StatusCode {
        let header = |name| headers.get(name).unwrap().to_str().unwrap();
        let (time, signature) = (header(TIME_HEADER), header(SIGNATURE_HEADER));
        let signed = key().check(Purpose::Report, time, signature, &body, now());
        assert_eq!(signed, Ok(()), "every report is signed");
        if let Some(refusal) = hub.refuse.lock().unwrap().pop() {
            return refusal;
        }
        let report = serde_json::from_slice(&body).unwrap();
        hub.reports.send_modify(|all| all.push(report));
        StatusCode::NO_CONTENT
    }

    fn job(&self, id: &str) -> Job {
        Job {
            id: id.into(),
            recording: format!("{}/recording?sig=1", self.address),
            report_to: format!("{}/reports", self.address),
            from_ms: 0,
        }
    }

    /// Waits until the reports are as `enough` says, and returns them.
    async fn wait_for(&self, enough: impl Fn(&[Report]) -> bool) -> Vec<Report> {
        let mut seen = self.reports.subscribe();
        let waited = seen.wait_for(|all| enough(all));
        let all = tokio::time::timeout(Duration::from_secs(30), waited).await;
        all.expect("the reports come").unwrap().clone()
    }

    async fn wait_for_end_of(&self, id: &str) -> Vec<Report> {
        self.wait_for(|all| all.iter().any(|r| ends(r) == Some(id)))
            .await
    }
}

fn ends(report: &Report) -> Option<&str> {
    match report {
        Report::Part { .. } => None,
        Report::Done { job, .. } | Report::Failed { job, .. } => Some(job),
    }
}

fn parts(reports: &[Report]) -> Vec<Part> {
    let part = |r: &Report| match r {
        Report::Part { part, .. } => Some(part.clone()),
        _ => None,
    };
    reports.iter().filter_map(part).collect()
}

fn failed(job: &str, why: Why, again: bool) -> Report {
    Report::Failed {
        job: job.into(),
        why,
        again,
    }
}

struct Running {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    ended: JoinHandle<std::io::Result<()>>,
}

impl Running {
    async fn start(hub: &Hub, engine: StandIn, idle: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut settings = Settings::new(key(), hub.address.parse().unwrap());
        settings.idle = idle;
        settings.waits = vec![Duration::from_millis(20); 3];
        settings.largest = 20_000_000;
        let (stop, stopping) = oneshot::channel();
        let ended = tokio::spawn(run(listener, settings, Arc::new(engine), async {
            let _ = stopping.await;
        }));
        Self {
            address,
            stop: Some(stop),
            ended,
        }
    }

    async fn busy(hub: &Hub) -> Self {
        Self::start(hub, StandIn::default(), Duration::from_secs(60)).await
    }

    fn post(&self, body: Vec<u8>, time: u64, signature: &str) -> reqwest::RequestBuilder {
        reqwest::Client::new()
            .post(format!("http://{}/v1/jobs", self.address))
            .header(TIME_HEADER, time)
            .header(SIGNATURE_HEADER, signature)
            .body(body)
    }

    async fn try_send(&self, job: &Job) -> reqwest::Result<(StatusCode, String)> {
        let body = serde_json::to_vec(job).unwrap();
        let signature = key().sign(Purpose::Job, now(), &body);
        let response = self.post(body, now(), &signature).send().await?;
        Ok((response.status(), response.text().await?))
    }

    async fn send(&self, job: &Job) -> (StatusCode, String) {
        self.try_send(job).await.unwrap()
    }

    /// Asks the service to stop, and waits until it has.
    async fn stop(&mut self) {
        let _ = self.stop.take().unwrap().send(());
        self.end().await;
    }

    async fn end(&mut self) {
        let ended = tokio::time::timeout(Duration::from_secs(20), &mut self.ended).await;
        ended.expect("the service ends").unwrap().unwrap();
    }
}

fn memo(seconds: u32) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = common::recording(dir.path(), "memo.m4a", seconds);
    std::fs::read(Path::new(&path)).unwrap()
}

#[tokio::test]
async fn a_talk_comes_back_in_signed_parts() {
    if !common::have_ffmpeg() {
        return;
    }
    let hub = Hub::start(memo(290)).await;
    let service = Running::busy(&hub).await;
    let (status, body) = service.send(&hub.job("a")).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::ACCEPTED, r#"{"state":"waiting"}"#)
    );
    let all = hub.wait_for_end_of("a").await;
    let parts = parts(&all);
    assert_eq!((parts.len(), all.len()), (3, 4), "{all:?}");
    assert_eq!(parts[0].start_ms, 0);
    assert_eq!(parts[0].end_ms, parts[1].start_ms);
    assert_eq!(parts[1].end_ms, parts[2].start_ms);
    let Report::Done {
        end_ms, total_ms, ..
    } = all[3]
    else {
        panic!("{all:?}")
    };
    assert_eq!(end_ms, parts[2].end_ms);
    assert!(total_ms.unwrap().abs_diff(end_ms) < 200);
}

#[tokio::test]
async fn only_the_hub_can_send_a_job() {
    let hub = Hub::start(Vec::new()).await;
    let service = Running::busy(&hub).await;
    let body = serde_json::to_vec(&hub.job("a")).unwrap();
    let other = Key::new("someone else's key, 32 bytes or more").unwrap();
    let good = key().sign(Purpose::Job, now(), &body);
    let mut changed = body.clone();
    changed[7] = b'b';
    let old = now() - 400;
    for (body, time, signature) in [
        (&body, now(), String::new()),
        (&body, now(), other.sign(Purpose::Job, now(), &body)),
        (&body, now(), key().sign(Purpose::Report, now(), &body)),
        (&body, now() + 60, good.clone()),
        (&changed, now(), good.clone()),
        (&body, old, key().sign(Purpose::Job, old, &body)),
    ] {
        let answer = service.post(body.clone(), time, &signature).send().await;
        assert_eq!(answer.unwrap().status(), StatusCode::UNAUTHORIZED);
    }
    let bare = reqwest::Client::new().post(format!("http://{}/v1/jobs", service.address));
    assert_eq!(
        bare.send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );

    // Signed, but not about the hub's own addresses.
    for elsewhere in ["http://169.254.169.254/x", "file:///etc/passwd", "nonsense"] {
        let (mut from, mut to) = (hub.job("a"), hub.job("a"));
        from.recording = elsewhere.into();
        to.report_to = elsewhere.into();
        assert_eq!(service.send(&from).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(service.send(&to).await.0, StatusCode::BAD_REQUEST);
    }
    assert_eq!(hub.fetched.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_job_sent_again_is_read_once() {
    if !common::have_ffmpeg() {
        return;
    }
    let hub = Hub::start(memo(5)).await;
    let slow = StandIn {
        slow: Duration::from_millis(300),
        ..StandIn::default()
    };
    let service = Running::start(&hub, slow, Duration::from_secs(60)).await;
    assert_eq!(service.send(&hub.job("a")).await.0, StatusCode::ACCEPTED);
    assert_eq!(service.send(&hub.job("b")).await.0, StatusCode::ACCEPTED);
    let again = |state: &str| (StatusCode::OK, format!(r#"{{"state":"{state}"}}"#));
    assert_eq!(service.send(&hub.job("a")).await, again("reading"));
    assert_eq!(service.send(&hub.job("b")).await, again("waiting"));
    let all = hub.wait_for_end_of("b").await;
    assert_eq!(service.send(&hub.job("a")).await, again("done"));
    assert_eq!(all.len(), 4, "a part and an end for each: {all:?}");
    assert_eq!(hub.fetched.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_talk_stopped_halfway_goes_on_from_its_last_part() {
    if !common::have_ffmpeg() {
        return;
    }
    let hub = Hub::start(memo(400)).await;
    let service = Running::busy(&hub).await;
    service.send(&hub.job("whole")).await;
    let whole = parts(&hub.wait_for_end_of("whole").await);
    assert_eq!(whole.len(), 4);
    hub.reports.send_replace(Vec::new());

    let slow = StandIn {
        slow: Duration::from_millis(400),
        ..StandIn::default()
    };
    let mut service = Running::start(&hub, slow, Duration::from_secs(60)).await;
    service.send(&hub.job("a")).await;
    service.send(&hub.job("next")).await;
    hub.wait_for(|all| !all.is_empty()).await;
    service.stop().await;
    let all = hub.reports.borrow().clone();
    assert!(all.contains(&failed("a", Why::Stopped, true)), "{all:?}");
    assert!(all.contains(&failed("next", Why::Stopped, true)), "{all:?}");
    let mut kept = parts(&all);
    assert!((1..4).contains(&kept.len()), "{all:?}");
    hub.reports.send_replace(Vec::new());

    let service = Running::busy(&hub).await;
    let mut rest = hub.job("a");
    rest.from_ms = kept.last().unwrap().end_ms;
    service.send(&rest).await;
    kept.extend(parts(&hub.wait_for_end_of("a").await));
    assert_eq!(kept, whole, "the same parts as without a stop");
}

#[tokio::test]
async fn a_hub_that_is_away_for_a_moment_misses_nothing() {
    if !common::have_ffmpeg() {
        return;
    }
    let hub = Hub::start(memo(5)).await;
    let service = Running::busy(&hub).await;
    let away = StatusCode::BAD_GATEWAY;
    hub.refuse.lock().unwrap().extend([away, away]);
    service.send(&hub.job("a")).await;
    let all = hub.wait_for_end_of("a").await;
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(matches!(all[1], Report::Done { .. }));

    // Away for longer than the tries last: the job ends, and can be sent again.
    hub.reports.send_replace(Vec::new());
    hub.refuse.lock().unwrap().extend([away; 4]);
    service.send(&hub.job("b")).await;
    service.send(&hub.job("c")).await;
    let all = hub.wait_for_end_of("c").await;
    assert!(all.iter().all(|r| ends(r) != Some("b")), "{all:?}");
    assert_eq!(service.send(&hub.job("b")).await.0, StatusCode::ACCEPTED);
    hub.wait_for_end_of("b").await;
}

#[tokio::test]
async fn a_talk_nobody_wants_any_more_is_dropped() {
    if !common::have_ffmpeg() {
        return;
    }
    let hub = Hub::start(memo(290)).await;
    let service = Running::busy(&hub).await;
    hub.refuse.lock().unwrap().push(StatusCode::GONE);
    service.send(&hub.job("deleted")).await;
    service.send(&hub.job("next")).await;
    let all = hub.wait_for_end_of("next").await;
    assert_eq!(
        all.len(),
        4,
        "only the next one's three parts and end: {all:?}"
    );
}

#[tokio::test]
async fn a_recording_that_fails_says_why_and_the_next_one_is_read() {
    if !common::have_ffmpeg() {
        return;
    }
    let hub = Hub::start(b"this is not a recording".to_vec()).await;
    let service = Running::busy(&hub).await;
    service.send(&hub.job("text")).await;
    let mut missing = hub.job("missing");
    missing.recording = format!("{}/nothing-here", hub.address);
    service.send(&missing).await;
    let all = hub.wait_for_end_of("missing").await;
    let expected = [
        failed("text", Why::Unreadable, false),
        failed("missing", Why::NotFetched, true),
    ];
    assert_eq!(all, expected);

    let big = Hub::start(vec![0; 20_000_001]).await;
    let service = Running::busy(&big).await;
    service.send(&big.job("big")).await;
    let all = big.wait_for_end_of("big").await;
    assert_eq!(all, [failed("big", Why::TooBig, false)]);
}

#[tokio::test]
async fn a_reader_that_is_broken_says_so_and_ends() {
    if !common::have_ffmpeg() {
        return;
    }
    let hub = Hub::start(memo(5)).await;
    let broken = StandIn {
        broken: true,
        slow: Duration::from_millis(200),
    };
    let mut service = Running::start(&hub, broken, Duration::from_secs(60)).await;
    service.send(&hub.job("a")).await;
    service.send(&hub.job("b")).await;
    service.end().await;
    let expected = [
        failed("a", Why::Reader, true),
        failed("b", Why::Stopped, true),
    ];
    assert_eq!(*hub.reports.borrow(), expected);
}

/// A job that arrives just as the service goes to sleep is read, or refused so that the hub
/// sends it again. It is never taken and then lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_at_the_moment_of_going_to_sleep_is_not_lost() {
    if !common::have_ffmpeg() {
        return;
    }
    let hub = Hub::start(memo(1)).await;
    let (mut taken, mut refused) = (0, 0);
    // Later after a job was taken, sooner after one was refused: that stays right at the moment.
    let mut delay = Duration::from_millis(40);
    for round in 0..60 {
        let idle = Duration::from_millis(40);
        let mut service = Running::start(&hub, StandIn::default(), idle).await;
        tokio::time::sleep(delay).await;
        let id = format!("job {round}");
        match service.try_send(&hub.job(&id)).await {
            Ok((StatusCode::ACCEPTED, _)) => {
                taken += 1;
                delay += Duration::from_millis(1);
                hub.wait_for_end_of(&id).await;
            }
            Ok((StatusCode::SERVICE_UNAVAILABLE, _)) | Err(_) => {
                refused += 1;
                delay = delay.saturating_sub(Duration::from_millis(1));
            }
            Ok(other) => panic!("{other:?}"),
        }
        service.end().await;
    }
    println!("{taken} taken and read, {refused} refused");
    assert!(taken > 0 && refused > 0, "{taken} taken, {refused} refused");
}
