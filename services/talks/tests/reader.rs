//! Reading a talk in parts, with a stand-in for the model.
#![allow(clippy::unwrap_used)]

mod common;

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use talks::engine::{Engine, EngineError, Segment};
use talks::reader::{Part, ReadError, Reader};

/// "Hears" a fingerprint of the exact samples it was given.
struct Fingerprint;

impl Engine for Fingerprint {
    fn hear(&self, samples: &[f32]) -> Result<Vec<Segment>, EngineError> {
        let mut hash = DefaultHasher::new();
        samples.iter().for_each(|s| s.to_bits().hash(&mut hash));
        Ok(vec![Segment {
            start_ms: 100,
            end_ms: samples.len() as u64 / 16 + 5_000,
            text: format!("{:x}", hash.finish()),
        }])
    }
}

struct Broken;

impl Engine for Broken {
    fn hear(&self, _: &[f32]) -> Result<Vec<Segment>, EngineError> {
        Err(EngineError("no".into()))
    }
}

async fn parts(path: &std::path::Path, from_ms: u64) -> Vec<Part> {
    let mut reader = Reader::open(path, Arc::new(Fingerprint), from_ms)
        .await
        .unwrap();
    let mut parts = Vec::new();
    while let Some(part) = reader.next().await.unwrap() {
        parts.push(part);
    }
    parts
}

#[tokio::test]
async fn a_long_talk_comes_in_parts_and_goes_on_after_a_stop() {
    if !common::have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let memo = common::recording(dir.path(), "memo.m4a", 400);
    let all = parts(&memo, 0).await;
    assert_eq!(all.len(), 4, "{all:?}");
    assert_eq!(all[0].start_ms, 0);
    assert!(all[3].end_ms.abs_diff(400_000) < 100);
    for pair in all.windows(2) {
        assert_eq!(
            pair[0].end_ms, pair[1].start_ms,
            "no sound is lost between parts"
        );
    }
    for part in &all {
        // The stand-in's times are from the window's start and run past its end.
        assert_eq!(part.segments[0].start_ms, part.start_ms + 100);
        assert_eq!(part.segments[0].end_ms, part.end_ms);
        // Each cut is in a pause: the last 0.4 seconds of every 2.
        let into = part.end_ms % 2_000;
        assert!(
            (1_550..2_000).contains(&into) || part == &all[3],
            "cut {into} ms in"
        );
    }
    // Going on from any part's end gives exactly the parts an unbroken reading gives.
    assert_eq!(parts(&memo, all[0].end_ms).await, all[1..]);
    assert_eq!(parts(&memo, all[2].end_ms).await, all[3..]);
    assert_eq!(parts(&memo, all[3].end_ms).await, []);
    assert_eq!(parts(&memo, 9_999_999_999).await, []);
}

#[tokio::test]
async fn an_engine_that_fails_is_an_error_and_not_an_empty_part() {
    if !common::have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let memo = common::recording(dir.path(), "memo.m4a", 5);
    let mut reader = Reader::open(&memo, Arc::new(Broken), 0).await.unwrap();
    assert!(matches!(reader.next().await, Err(ReadError::Engine(_))));
}
