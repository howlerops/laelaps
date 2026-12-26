//! The reader behind an address: `POST /v1/jobs` takes a signed [`Job`], and signed [`Report`]s
//! go to the hub as it is read, one job at a time.
//!
//! It ends by itself when it has had nothing to do for a while, so that the computer it runs on
//! can sleep. A job may arrive at that very moment. Whether to take a job and whether to end are
//! decided under one lock, so a job is either taken and then read, or refused with 503. It is
//! never taken and forgotten.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Router, serve};
use reqwest::Url;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::engine::Engine;
use crate::job::{Job, Report, Why};
use crate::reader::{ReadError, Reader};
use crate::sign::{Key, Purpose, SIGNATURE_HEADER, TIME_HEADER};
use crate::sound::SoundError;

/// The largest job message. It is a few short fields.
const LARGEST_JOB: usize = 16 * 1024;

/// How many jobs may wait. The hub keeps the rest.
const MOST_WAITING: usize = 20;

/// How many finished jobs are remembered, to know one that is sent again.
const REMEMBERED: usize = 200;

pub struct Settings {
    pub key: Key,
    /// The hub's address. Recordings come from it and reports go to it, and to nowhere else.
    pub hub: Url,
    /// Ends the service after this long without a job.
    pub idle: Duration,
    /// The largest recording, in bytes.
    pub largest: u64,
    /// The waits between tries to reach the hub. After the last one the reader gives up.
    pub waits: Vec<Duration>,
}

impl Settings {
    pub fn new(key: Key, hub: Url) -> Self {
        Self {
            key,
            hub,
            idle: Duration::from_secs(120),
            largest: 1024 * 1024 * 1024,
            waits: [1, 2, 5, 10, 20, 30].map(Duration::from_secs).to_vec(),
        }
    }
}

#[derive(Default)]
struct Jobs {
    /// No more jobs are taken: the service is ending.
    closed: bool,
    /// The first one is being read.
    waiting: VecDeque<Job>,
    done: VecDeque<String>,
}

struct Service {
    settings: Settings,
    engine: Arc<dyn Engine>,
    http: reqwest::Client,
    jobs: Mutex<Jobs>,
    arrived: Notify,
}

/// Why a job is no longer being read.
enum End {
    Failed(Why),
    /// The hub no longer wants it, or can't be told. There is nobody to report to.
    Dropped(String),
}

/// Runs until `stop` is ready, or until there has been no job for the idle time. When it returns,
/// the engine's thread may still be busy with a window that nobody waits for.
pub async fn run(
    listener: TcpListener,
    settings: Settings,
    engine: Arc<dyn Engine>,
    stop: impl Future<Output = ()>,
) -> std::io::Result<()> {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(std::io::Error::other)?;
    let service = Arc::new(Service {
        settings,
        engine,
        http,
        jobs: Mutex::default(),
        arrived: Notify::new(),
    });
    let router = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/v1/jobs", post(take))
        .layer(DefaultBodyLimit::max(LARGEST_JOB))
        .with_state(service.clone());
    let (ended, ending) = tokio::sync::oneshot::channel::<()>();
    let server = serve(listener, router).with_graceful_shutdown(async move {
        let _ = ending.await;
    });
    let work = async {
        tokio::select! {
            () = service.work() => {}
            () = stop => service.stop().await,
        }
        // The server refuses the requests it already has and ends, but it doesn't wait for a
        // caller who never finishes asking.
        let _ = ended.send(());
        tokio::time::sleep(Duration::from_secs(5)).await;
    };
    tokio::select! {
        served = server.into_future() => served,
        () = work => Ok(()),
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn answer(status: StatusCode, field: &str, value: &str) -> Response {
    let json = [(header::CONTENT_TYPE, "application/json")];
    (status, json, json!({ field: value }).to_string()).into_response()
}

fn try_later(why: &str) -> Response {
    let mut response = answer(StatusCode::SERVICE_UNAVAILABLE, "error", why);
    let soon = header::HeaderValue::from_static("5");
    response.headers_mut().insert(header::RETRY_AFTER, soon);
    response
}

async fn take(State(service): State<Arc<Service>>, headers: HeaderMap, body: Bytes) -> Response {
    let header = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    let checked = service.settings.key.check(
        Purpose::Job,
        header(TIME_HEADER),
        header(SIGNATURE_HEADER),
        &body,
        unix_seconds(),
    );
    if let Err(refused) = checked {
        return answer(StatusCode::UNAUTHORIZED, "error", &refused.to_string());
    }
    let job: Job = match serde_json::from_slice(&body) {
        Ok(job) => job,
        Err(e) => return answer(StatusCode::BAD_REQUEST, "error", &e.to_string()),
    };
    if !service.on_the_hub(&job.recording) || !service.on_the_hub(&job.report_to) {
        return answer(
            StatusCode::BAD_REQUEST,
            "error",
            "an address is not on the hub",
        );
    }
    service.accept(job)
}

impl Service {
    fn jobs(&self) -> MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn on_the_hub(&self, address: &str) -> bool {
        Url::parse(address).is_ok_and(|url| url.origin() == self.settings.hub.origin())
    }

    fn accept(&self, job: Job) -> Response {
        let mut jobs = self.jobs();
        if let Some(place) = jobs.waiting.iter().position(|j| j.id == job.id) {
            let state = if place == 0 { "reading" } else { "waiting" };
            return answer(StatusCode::OK, "state", state);
        }
        if jobs.done.contains(&job.id) {
            return answer(StatusCode::OK, "state", "done");
        }
        if jobs.closed {
            return try_later("the reader is going to sleep");
        }
        if jobs.waiting.len() >= MOST_WAITING {
            return try_later("too many talks are waiting");
        }
        jobs.waiting.push_back(job);
        self.arrived.notify_one();
        answer(StatusCode::ACCEPTED, "state", "waiting")
    }

    /// Reads jobs until there are none for the idle time.
    async fn work(self: &Arc<Self>) {
        loop {
            let next = self.jobs().waiting.front().cloned();
            let Some(job) = next else {
                if tokio::time::timeout(self.settings.idle, self.arrived.notified())
                    .await
                    .is_err()
                {
                    // A job may have come in since the time ran out. It is read first, if so.
                    let mut jobs = self.jobs();
                    if jobs.waiting.is_empty() {
                        jobs.closed = true;
                        return;
                    }
                }
                continue;
            };
            let started = Instant::now();
            let end = self.read(&job).await;
            let took = started.elapsed().as_secs();
            let mut stuck = false;
            match end {
                Ok(()) => eprintln!("job {}: done in {took} s", job.id),
                Err((End::Dropped(why), _)) => eprintln!("job {}: dropped: {why}", job.id),
                Err((End::Failed(why), detail)) => {
                    eprintln!("job {}: {why:?} after {took} s: {detail}", job.id);
                    stuck = why == Why::Reader;
                    let failed = Report::Failed {
                        job: job.id.clone(),
                        why,
                        again: why.again(),
                    };
                    let _ = self.report(&job, &failed).await;
                }
            }
            {
                let mut jobs = self.jobs();
                jobs.waiting.pop_front();
                jobs.closed |= stuck;
            }
            if stuck {
                // The engine may still hold every core. A new process is the only sure way out.
                self.stop().await;
                return;
            }
        }
    }

    /// Takes no more jobs, and tells the hub about each one it has to send again.
    async fn stop(self: &Arc<Self>) {
        let left = {
            let mut jobs = self.jobs();
            jobs.closed = true;
            std::mem::take(&mut jobs.waiting)
        };
        let mut telling = tokio::task::JoinSet::new();
        for job in left {
            let service = self.clone();
            telling.spawn(async move {
                let stopped = Report::Failed {
                    job: job.id.clone(),
                    why: Why::Stopped,
                    again: true,
                };
                // One quick try: whatever is stopping the reader won't wait long.
                let told = service.send(&job, &stopped);
                let told = tokio::time::timeout(Duration::from_secs(3), told).await;
                let told = matches!(told, Ok(Ok(status)) if status.is_success());
                eprintln!("job {}: stopped, and the hub knows: {told}", job.id);
            });
        }
        telling.join_all().await;
    }

    async fn read(&self, job: &Job) -> Result<(), (End, String)> {
        let failed = |why, detail: String| (End::Failed(why), detail);
        let dir = tempfile::tempdir().map_err(|e| failed(Why::Reader, e.to_string()))?;
        let path = dir.path().join("recording");
        self.fetch(&job.recording, &path).await?;
        let read = |e: ReadError| {
            let why = match e {
                ReadError::Sound(SoundError::Unreadable(_)) => Why::Unreadable,
                ReadError::TooLong => Why::TooLong,
                _ => Why::Reader,
            };
            failed(why, e.to_string())
        };
        let mut reader = Reader::open(&path, self.engine.clone(), job.from_ms)
            .await
            .map_err(read)?;
        let total_ms = reader.stated_ms;
        while let Some(part) = reader.next().await.map_err(read)? {
            let report = Report::Part {
                job: job.id.clone(),
                total_ms,
                part,
            };
            self.report(job, &report).await?;
        }
        let done = Report::Done {
            job: job.id.clone(),
            end_ms: reader.at_ms(),
            total_ms,
        };
        self.report(job, &done).await?;
        // The hub has all of it.
        let mut jobs = self.jobs();
        jobs.done.push_back(job.id.clone());
        if jobs.done.len() > REMEMBERED {
            jobs.done.pop_front();
        }
        Ok(())
    }

    /// Puts the recording at `path`, trying again when the hub doesn't answer.
    async fn fetch(&self, address: &str, path: &std::path::Path) -> Result<(), (End, String)> {
        let mut waits = self.settings.waits.iter();
        loop {
            let (why, detail) = match self.fetch_once(address, path).await {
                Ok(()) => return Ok(()),
                Err(e) => e,
            };
            match waits.next() {
                Some(wait) if why.is_none() => tokio::time::sleep(*wait).await,
                _ => return Err((End::Failed(why.unwrap_or(Why::NotFetched)), detail)),
            }
        }
    }

    /// `Err` with a reason is final; without one, another try may work.
    async fn fetch_once(
        &self,
        address: &str,
        path: &std::path::Path,
    ) -> Result<(), (Option<Why>, String)> {
        // The address is a signed link, so it stays out of what is logged.
        let network = |e: reqwest::Error| (None, e.without_url().to_string());
        let disk = |e: std::io::Error| (Some(Why::Reader), e.to_string());
        let too_big = || (Some(Why::TooBig), "the recording is too big".to_owned());
        let mut response = self.http.get(address).send().await.map_err(network)?;
        let status = response.status();
        if !status.is_success() {
            let why = (!worth_another_try(status)).then_some(Why::NotFetched);
            return Err((why, format!("the hub answered {status}")));
        }
        let largest = self.settings.largest;
        if response.content_length().is_some_and(|n| n > largest) {
            return Err(too_big());
        }
        let mut file = tokio::fs::File::create(path).await.map_err(disk)?;
        let mut size = 0;
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            size += chunk.len() as u64;
            if size > largest {
                return Err(too_big());
            }
            file.write_all(&chunk).await.map_err(disk)?;
        }
        file.flush().await.map_err(disk)
    }

    async fn send(&self, job: &Job, report: &Report) -> Result<StatusCode, String> {
        let body = serde_json::to_vec(report).map_err(|e| e.to_string())?;
        let now = unix_seconds();
        let signature = self.settings.key.sign(Purpose::Report, now, &body);
        let request = self
            .http
            .post(&job.report_to)
            .timeout(Duration::from_secs(30))
            .header(header::CONTENT_TYPE, "application/json")
            .header(TIME_HEADER, now)
            .header(SIGNATURE_HEADER, signature)
            .body(body);
        let response = request.send().await;
        response
            .map(|r| r.status())
            .map_err(|e| e.without_url().to_string())
    }

    /// Sends a report until the hub takes it. A hub that says no, or that can't be reached for
    /// all the tries, ends the job.
    async fn report(&self, job: &Job, report: &Report) -> Result<(), (End, String)> {
        let mut waits = self.settings.waits.iter();
        loop {
            let why = match self.send(job, report).await {
                Ok(status) if status.is_success() => return Ok(()),
                Ok(status) if !worth_another_try(status) => {
                    let why = format!("the hub answered {status} to a report");
                    return Err((End::Dropped(why), String::new()));
                }
                Ok(status) => format!("the hub kept answering {status}"),
                Err(e) => e,
            };
            match waits.next() {
                Some(wait) => tokio::time::sleep(*wait).await,
                None => return Err((End::Dropped(why), String::new())),
            }
        }
    }
}

fn worth_another_try(status: StatusCode) -> bool {
    status.is_server_error()
        || status == StatusCode::TOO_MANY_REQUESTS
        || status == StatusCode::REQUEST_TIMEOUT
}
