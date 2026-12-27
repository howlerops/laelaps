//! One recording, read part by part.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cut;
use crate::engine::{Engine, EngineError, Segment};
use crate::sound::{SAMPLES_PER_MS, Sound, SoundError, ms_of, samples_in, stated_length};

/// The longest recording that is read.
pub const LONGEST: Duration = Duration::from_secs(4 * 60 * 60);

/// A window may take this long, and this many times its own length on top. Hearing a window is
/// much faster than speech, so past that something is stuck.
const PATIENCE: Duration = Duration::from_secs(30);
const PATIENCE_PER_LENGTH: u32 = 3;

/// The words of one stretch of a talk. Its times are from the start of the talk. Parts touch: one
/// starts where the one before it ended, so `end_ms` is where to go on after a stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub start_ms: u64,
    pub end_ms: u64,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    #[error(transparent)]
    Sound(#[from] SoundError),
    #[error("the recording is longer than {} hours", LONGEST.as_secs() / 3600)]
    TooLong,
    #[error("the words could not be made out: {0}")]
    Engine(#[from] EngineError),
    /// The engine's thread may still be busy; nothing here can stop it.
    #[error("reading {0:?} of sound took far too long")]
    Stuck(Duration),
}

pub struct Reader {
    sound: Sound,
    engine: Arc<dyn Engine>,
    /// Decoded and not heard yet.
    waiting: Vec<f32>,
    /// Where `waiting` starts, in samples from the start of the talk.
    at: usize,
    ended: bool,
    /// How long the recording says it is.
    pub stated_ms: Option<u64>,
}

impl Reader {
    /// Starts reading `path`, from `from_ms` on (0, or the `end_ms` of the last part kept).
    pub async fn open(
        path: &Path,
        engine: Arc<dyn Engine>,
        from_ms: u64,
    ) -> Result<Self, ReadError> {
        let stated_ms = stated_length(path).await;
        if stated_ms.is_some_and(|ms| u128::from(ms) > LONGEST.as_millis()) {
            return Err(ReadError::TooLong);
        }
        let mut reader = Self {
            sound: Sound::open(path)?,
            engine,
            waiting: Vec::new(),
            at: 0,
            ended: false,
            stated_ms,
        };
        reader.skip_to(from_ms).await?;
        Ok(reader)
    }

    /// Decodes and drops the sound before `from_ms`. Asking ffmpeg to jump there would be quicker
    /// (this takes a few seconds an hour), but it may land a little off, and then the parts after
    /// a stop would not be the ones an unbroken reading gives.
    async fn skip_to(&mut self, from_ms: u64) -> Result<(), ReadError> {
        let from = usize::try_from(from_ms).unwrap_or(usize::MAX / SAMPLES_PER_MS);
        let from = from.min(samples_in(LONGEST) / SAMPLES_PER_MS) * SAMPLES_PER_MS;
        while self.at < from && !self.ended {
            let count = (from - self.at).min(cut::needed());
            let dropped = self.sound.next(count).await?.len();
            self.at += dropped;
            self.ended = dropped < count;
        }
        Ok(())
    }

    /// Where the reader is: everything before this has been returned.
    pub fn at_ms(&self) -> u64 {
        ms_of(self.at)
    }

    /// The next part, or `None` at the end of the talk. A stretch without words is a part too,
    /// with no segments.
    pub async fn next(&mut self) -> Result<Option<Part>, ReadError> {
        if !self.ended {
            // One more than needed, to know whether the talk goes on after this window.
            let count = cut::needed() + 1 - self.waiting.len();
            let more = self.sound.next(count).await?;
            self.ended = more.len() < count;
            self.waiting.extend(more);
        }
        if self.waiting.is_empty() {
            return Ok(None);
        }
        if self.at + self.waiting.len() > samples_in(LONGEST) {
            return Err(ReadError::TooLong);
        }
        let rest = self
            .waiting
            .split_off(cut::next_cut(&self.waiting, self.ended));
        let window = std::mem::replace(&mut self.waiting, rest);
        let start_ms = self.at_ms();
        self.at += window.len();
        let end_ms = self.at_ms();
        let mut segments = self.hear(window).await?;
        for segment in &mut segments {
            // The model may place the last words a little past the end of the sound.
            segment.start_ms = (segment.start_ms + start_ms).min(end_ms);
            segment.end_ms = (segment.end_ms + start_ms).clamp(segment.start_ms, end_ms);
        }
        Ok(Some(Part {
            start_ms,
            end_ms,
            segments,
        }))
    }

    async fn hear(&self, window: Vec<f32>) -> Result<Vec<Segment>, ReadError> {
        let length = Duration::from_millis(ms_of(window.len()));
        let engine = self.engine.clone();
        let work = tokio::task::spawn_blocking(move || engine.hear(&window));
        match tokio::time::timeout(PATIENCE + length * PATIENCE_PER_LENGTH, work).await {
            Ok(Ok(heard)) => Ok(heard?),
            Ok(Err(e)) => Err(EngineError(format!("the engine stopped: {e}")).into()),
            Err(_) => Err(ReadError::Stuck(length)),
        }
    }
}
