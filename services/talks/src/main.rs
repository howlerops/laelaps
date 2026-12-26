//! `talks read`: a recording on this computer into timed text. `talks serve`: the same for the
//! hub's recordings.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use talks::reader::{Part, Reader};
use talks::service::{self, Settings};
use talks::sign::{Key, SHORTEST_KEY};
use talks::whisper::Whisper;

const USAGE: &str =
    "usage: talks read <recording> [--model <file>] [--from <seconds>] [--threads <n>] [--json]
The model is a whisper.cpp file; TALKS_MODEL names it when --model does not.
       talks serve
Set TALKS_MODEL, TALKS_HUB (the hub's address) and TALKS_KEY (the key it shares with the hub).
TALKS_LISTEN is 0.0.0.0:8080 and TALKS_IDLE_SECONDS is 120 unless set. See README.md.";

struct ReadArgs {
    recording: PathBuf,
    model: PathBuf,
    from: Duration,
    threads: usize,
    json: bool,
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

fn read_args(mut args: impl Iterator<Item = String>) -> Result<ReadArgs> {
    let mut recording = None;
    let mut model = std::env::var_os("TALKS_MODEL").map(PathBuf::from);
    let mut from = Duration::ZERO;
    let mut threads = threads();
    let mut json = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--model" => model = Some(value()?.into()),
            "--from" => {
                from = Duration::try_from_secs_f64(value()?.parse()?).context("--from")?;
            }
            "--threads" => threads = value()?.parse().context("--threads")?,
            "--json" => json = true,
            _ if arg.starts_with("--") || recording.is_some() => bail!("{USAGE}"),
            _ => recording = Some(PathBuf::from(arg)),
        }
    }
    Ok(ReadArgs {
        recording: recording.context(USAGE)?,
        model: model.context("name the model with --model or TALKS_MODEL")?,
        from,
        threads,
        json,
    })
}

fn setting(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("set {name}. {USAGE}"))
}

/// The hub's address: https, or plain http on this computer.
fn hub_address(text: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(text).context("TALKS_HUB")?;
    let here = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    match url.scheme() {
        "https" => Ok(url),
        "http" if here => Ok(url),
        _ => bail!("TALKS_HUB has to start with https://"),
    }
}

/// The platform asks with SIGTERM, a person with Ctrl-C.
async fn asked_to_stop() -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = terminate.recv() => Ok(()),
        done = tokio::signal::ctrl_c() => Ok(done?),
    }
}

async fn serve() -> Result<()> {
    let key = Key::new(&setting("TALKS_KEY")?)
        .with_context(|| format!("TALKS_KEY has to be {SHORTEST_KEY} characters or more"))?;
    let mut settings = Settings::new(key, hub_address(&setting("TALKS_HUB")?)?);
    if let Ok(seconds) = std::env::var("TALKS_IDLE_SECONDS") {
        settings.idle = Duration::from_secs(seconds.parse().context("TALKS_IDLE_SECONDS")?);
    }
    let listen = std::env::var("TALKS_LISTEN").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let started = Instant::now();
    let engine = Whisper::load(setting("TALKS_MODEL")?.as_ref(), threads())?;
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    let ready = started.elapsed().as_millis();
    eprintln!("listening on {listen}, ready in {ready} ms");
    let stop = async {
        if let Err(e) = asked_to_stop().await {
            eprintln!("signals can't be heard, so this stops when idle only: {e}");
            std::future::pending::<()>().await;
        }
    };
    service::run(listener, settings, Arc::new(engine), stop).await?;
    eprintln!("nothing left to do");
    Ok(())
}

/// `1:02:03.4`, or `2:03.4` within the first hour.
fn clock(ms: u64) -> String {
    let (tenths, s, m, h) = (
        ms % 1000 / 100,
        ms / 1000 % 60,
        ms / 60_000 % 60,
        ms / 3_600_000,
    );
    if h > 0 {
        format!("{h}:{m:02}:{s:02}.{tenths}")
    } else {
        format!("{m}:{s:02}.{tenths}")
    }
}

fn print(part: &Part, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(part)?);
        return Ok(());
    }
    for s in &part.segments {
        println!("[{} - {}] {}", clock(s.start_ms), clock(s.end_ms), s.text);
    }
    Ok(())
}

async fn read(args: ReadArgs) -> Result<()> {
    let engine = Arc::new(Whisper::load(&args.model, args.threads)?);
    let from_ms = u64::try_from(args.from.as_millis())?;
    let started = Instant::now();
    let mut reader = Reader::open(&args.recording, engine, from_ms).await?;
    let of = reader.stated_ms.map(clock).unwrap_or_else(|| "?".into());
    while let Some(part) = reader.next().await? {
        print(&part, args.json)?;
        eprintln!("{} of {of}", clock(part.end_ms));
    }
    let took = started.elapsed().as_secs_f64();
    let read = reader.at_ms().saturating_sub(from_ms) as f64 / 1000.0;
    eprintln!(
        "read {read:.1} s of sound in {took:.1} s, {:.1} times as fast as speech",
        read / took
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let runtime = tokio::runtime::Runtime::new()?;
    let result = match args.next().as_deref() {
        Some("read") => runtime.block_on(read(read_args(args)?)),
        Some("serve") => runtime.block_on(serve()),
        _ => bail!("{USAGE}"),
    };
    // A stuck engine must not keep the process here.
    runtime.shutdown_background();
    result
}

#[cfg(test)]
mod tests {
    use super::{clock, hub_address};

    #[test]
    fn the_hub_is_reached_over_https() {
        assert!(hub_address("https://hub.example").is_ok());
        assert!(hub_address("http://127.0.0.1:8787").is_ok());
        for wrong in ["http://hub.example", "hub.example", "file:///etc", ""] {
            assert!(hub_address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn times_read_like_a_clock() {
        assert_eq!(clock(0), "0:00.0");
        assert_eq!(clock(62_340), "1:02.3");
        assert_eq!(clock(3_723_400), "1:02:03.4");
    }
}
