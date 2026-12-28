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

/// The real command starts, answers, and ends on its own when it has nothing to do.
#[tokio::test]
async fn the_service_wakes_and_goes_to_sleep() {
    let Some(model) = std::env::var_os("TALKS_MODEL") else {
        println!("SKIPPED: set TALKS_MODEL");
        return;
    };
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = port.local_addr().unwrap().to_string();
    drop(port);
    let serve = |key: &str, idle: &str| {
        Command::new(env!("CARGO_BIN_EXE_talks"))
            .arg("serve")
            .env("TALKS_MODEL", &model)
            .env("TALKS_HUB", "https://hub.example")
            .env("TALKS_KEY", key)
            .env("TALKS_LISTEN", &address)
            .env("TALKS_IDLE_SECONDS", idle)
            .spawn()
            .unwrap()
    };
    assert!(!serve("too short", "1").wait().unwrap().success());

    let key = "a key for tests, 32 bytes or more";
    let started = std::time::Instant::now();
    let mut service = serve(key, "60");
    while reqwest::get(format!("http://{address}/healthz"))
        .await
        .is_err()
    {
        assert!(started.elapsed().as_secs() < 20, "it answers");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    println!("answers after {} ms", started.elapsed().as_millis());
    let asked = Command::new("kill").arg(service.id().to_string()).status();
    assert!(asked.unwrap().success());
    assert!(service.wait().unwrap().success(), "it ends when asked");

    assert!(
        serve(key, "1").wait().unwrap().success(),
        "it ends when idle"
    );
}
