//! `talks read`: a recording on this computer into timed text.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use talks::reader::{Part, Reader};
use talks::whisper::Whisper;

const USAGE: &str =
    "usage: talks read <recording> [--model <file>] [--from <seconds>] [--threads <n>] [--json]
The model is a whisper.cpp file; TALKS_MODEL names it when --model does not. See README.md.";

struct ReadArgs {
    recording: PathBuf,
    model: PathBuf,
    from: Duration,
    threads: usize,
    json: bool,
}

fn read_args(mut args: impl Iterator<Item = String>) -> Result<ReadArgs> {
    let mut recording = None;
    let mut model = std::env::var_os("TALKS_MODEL").map(PathBuf::from);
    let mut from = Duration::ZERO;
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get());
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
        _ => bail!("{USAGE}"),
    };
    // A stuck engine must not keep the process here.
    runtime.shutdown_background();
    result
}

#[cfg(test)]
mod tests {
    use super::clock;

    #[test]
    fn times_read_like_a_clock() {
        assert_eq!(clock(0), "0:00.0");
        assert_eq!(clock(62_340), "1:02.3");
        assert_eq!(clock(3_723_400), "1:02:03.4");
    }
}
