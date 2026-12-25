//! Real words out of the real model. It runs when TALKS_MODEL names a model file and TALKS_SPEECH
//! a recording of President Kennedy's "ask not" (whisper.cpp's samples/jfk.wav), as the talks
//! workflow does.
#![allow(clippy::unwrap_used)]

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use talks::engine::{Engine, EngineError};
use talks::reader::Reader;
use talks::whisper::Whisper;

#[test]
fn a_missing_model_is_an_error() {
    let missing = Whisper::load(Path::new("/nonexistent/model.bin"), 1);
    assert!(matches!(missing, Err(EngineError(why)) if why.contains("can't be loaded")));
}

#[tokio::test]
async fn a_voice_memo_becomes_timed_text() {
    let (Some(model), Some(speech)) = (
        std::env::var_os("TALKS_MODEL"),
        std::env::var_os("TALKS_SPEECH"),
    ) else {
        println!("SKIPPED: set TALKS_MODEL and TALKS_SPEECH");
        return;
    };
    let engine = Arc::new(Whisper::load(Path::new(&model), 4).unwrap());
    assert_eq!(
        engine.hear(&[0.0; 32_000]).unwrap(),
        [],
        "silence has no words"
    );

    // Two seconds of quiet, then the speech, as a memo with its index at the end.
    let dir = tempfile::tempdir().unwrap();
    let memo = dir.path().join("memo.m4a");
    let made = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&speech)
        .args([
            "-af",
            "adelay=2000:all=1",
            "-ar",
            "48000",
            "-ac",
            "1",
            "-b:a",
            "64k",
        ])
        .arg(&memo)
        .status()
        .unwrap();
    assert!(made.success());

    let mut reader = Reader::open(&memo, engine, 0).await.unwrap();
    let part = reader.next().await.unwrap().unwrap();
    assert_eq!(reader.next().await.unwrap(), None);
    let text: Vec<&str> = part.segments.iter().map(|s| s.text.as_str()).collect();
    let text = text.join(" ").to_lowercase();
    assert!(
        text.contains("ask not what your country can do for you"),
        "{text}"
    );
    // The words end 13 seconds in, and each piece follows the one before it.
    let mut last = 0;
    for s in &part.segments {
        assert!(
            s.start_ms >= last && s.end_ms > s.start_ms,
            "{:?}",
            part.segments
        );
        last = s.start_ms;
    }
    let end = part.segments.last().unwrap().end_ms;
    assert!((11_000..=13_100).contains(&end), "{:?}", part.segments);
}
