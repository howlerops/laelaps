//! The reader: a recorded talk into timed text, on the computer it runs on. No sound leaves it.
//!
//! - [`sound`]: `ffmpeg` decodes the recording from disk, a little at a time.
//! - [`cut`]: a long talk is heard in windows of about two minutes, cut where nobody is speaking.
//! - [`engine`]: what hears a window. whisper.cpp behind the `whisper` feature, a stand-in in tests.
//! - [`reader`]: the three together, one [`reader::Part`] at a time, from any part onwards.
//!
//! It started as knowledge-ops' `ko-stt-local` (MIT, the same owner). README.md says what changed.

pub mod cut;
pub mod engine;
pub mod reader;
pub mod sound;

#[cfg(feature = "whisper")]
pub mod whisper;
