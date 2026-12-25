//! A recording into 16 kHz mono samples, which is what whisper.cpp hears.
//!
//! `ffmpeg` reads the recording **from disk**. A recorder doesn't know a memo's length until it
//! ends, so the file's index is often written after its sound, and a decoder has to jump to the end
//! and back. knowledge-ops gave `ffmpeg` the bytes through a pipe, which cannot jump: of files laid
//! out that way, 5 seconds decoded and everything from 20 seconds to 45 minutes did not.
//! (tests/sound.rs keeps such a file. A real iPhone memo's layout is still to be checked.)
//!
//! The samples come back through a pipe as they are asked for, so a talk of any length takes the
//! memory of one window.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, ChildStdout, Command};
use tokio::task::JoinHandle;

pub const SAMPLE_RATE: usize = 16_000;
pub const SAMPLES_PER_MS: usize = SAMPLE_RATE / 1000;

/// The containers a recording may come in. `ffmpeg` also reads playlists, which name other files
/// and addresses to open; a recording someone sent must not be able to do that.
const CONTAINERS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,ogg,mp3,aac,wav,flac,aiff,caf,amr";

/// The most of `ffmpeg`'s complaint that is kept.
const COMPLAINT: u64 = 2_000;

/// The longest `ffmpeg` may take to give the next bytes. It reads a local file, so this is only
/// for one that hangs.
const STALL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SoundError {
    #[error("ffmpeg is not installed here, and recordings need it")]
    NoFfmpeg,
    #[error("the recording can't be read: {0}")]
    Unreadable(String),
    #[error("ffmpeg stopped answering")]
    Stalled,
}

/// The samples in `d`.
pub fn samples_in(d: Duration) -> usize {
    usize::try_from(d.as_millis()).unwrap_or(usize::MAX / SAMPLES_PER_MS) * SAMPLES_PER_MS
}

/// The length of `samples` in milliseconds.
pub fn ms_of(samples: usize) -> u64 {
    (samples / SAMPLES_PER_MS) as u64
}

fn command(program: &str, path: &Path) -> Command {
    let mut input = std::ffi::OsString::from("file:");
    input.push(path);
    let mut command = Command::new(program);
    command
        .args(["-hide_banner", "-loglevel", "error"])
        .args(["-protocol_whitelist", "file"])
        .args(["-format_whitelist", CONTAINERS])
        .arg("-i")
        .arg(input)
        // The file is a stranger's: the decoder gets none of this process's environment.
        .env_clear()
        .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

fn cannot_start(e: std::io::Error) -> SoundError {
    match e.kind() {
        std::io::ErrorKind::NotFound => SoundError::NoFfmpeg,
        _ => SoundError::Unreadable(format!("ffmpeg can't be started: {e}")),
    }
}

async fn in_time<T>(work: impl Future<Output = std::io::Result<T>>) -> Result<T, SoundError> {
    match tokio::time::timeout(STALL, work).await {
        Ok(done) => done.map_err(|e| SoundError::Unreadable(e.to_string())),
        Err(_) => Err(SoundError::Stalled),
    }
}

/// How long the recording says it is, in milliseconds. `None` when it doesn't say, as a browser's
/// recording often doesn't.
pub async fn stated_length(path: &Path) -> Option<u64> {
    let output = command("ffprobe", path)
        .args(["-show_entries", "format=duration", "-of", "csv=p=0"])
        .output();
    let output = in_time(output).await.ok()?;
    let seconds: f64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()?;
    (seconds.is_finite() && seconds > 0.0).then_some((seconds * 1000.0) as u64)
}

/// A recording being decoded. `ffmpeg` is stopped when this is dropped.
pub struct Sound {
    child: Child,
    samples: ChildStdout,
    complaint: JoinHandle<String>,
}

impl Sound {
    pub fn open(path: &Path) -> Result<Self, SoundError> {
        let mut child = command("ffmpeg", path)
            // The first sound track only: newer iPhones add a second one that ffmpeg can't read.
            .args([
                "-map", "0:a:0", "-ac", "1", "-ar", "16000", "-f", "s16le", "pipe:1",
            ])
            .spawn()
            .map_err(cannot_start)?;
        let (Some(samples), Some(errors)) = (child.stdout.take(), child.stderr.take()) else {
            return Err(SoundError::Unreadable("ffmpeg has no output".into()));
        };
        Ok(Self {
            child,
            samples,
            complaint: tokio::spawn(first_words(errors)),
        })
    }

    /// The next `count` samples; fewer only at the end of the recording.
    pub async fn next(&mut self, count: usize) -> Result<Vec<f32>, SoundError> {
        let mut bytes = Vec::new();
        let mut wanted = (&mut self.samples).take(count as u64 * 2);
        in_time(wanted.read_to_end(&mut bytes)).await?;
        if bytes.len() < count * 2 {
            self.check_end().await?;
        }
        let samples = bytes.as_chunks::<2>().0.iter();
        Ok(samples
            .map(|&s| f32::from(i16::from_le_bytes(s)) / 32_768.0)
            .collect())
    }

    /// `ffmpeg` has said all it will: did it reach the end, or give up?
    async fn check_end(&mut self) -> Result<(), SoundError> {
        let status = in_time(self.child.wait()).await?;
        if status.success() {
            return Ok(());
        }
        let complaint = (&mut self.complaint).await.unwrap_or_default();
        Err(SoundError::Unreadable(if complaint.is_empty() {
            format!("ffmpeg ended with {status}")
        } else {
            complaint
        }))
    }
}

/// The start of what `from` says, all of it read so that the writer never waits.
async fn first_words(mut from: impl AsyncRead + Unpin) -> String {
    let mut kept = Vec::new();
    let _ = (&mut from).take(COMPLAINT).read_to_end(&mut kept).await;
    let _ = tokio::io::copy(&mut from, &mut tokio::io::sink()).await;
    String::from_utf8_lossy(&kept).trim().to_owned()
}
