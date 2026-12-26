//! Recordings made on the spot, laid out like a voice memo from an iPhone.
#![allow(dead_code, clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

/// Whether ffmpeg is here. The talks workflow sets TALKS_NEED_FFMPEG, so there a missing ffmpeg
/// fails the tests instead of skipping them.
pub fn have_ffmpeg() -> bool {
    let have = Command::new("ffmpeg").arg("-version").output().is_ok();
    assert!(
        have || std::env::var_os("TALKS_NEED_FFMPEG").is_none(),
        "ffmpeg is missing"
    );
    if !have {
        println!("SKIPPED: no ffmpeg on PATH");
    }
    have
}

/// A rising tone in bursts of 1.6 seconds with 0.4 seconds of quiet between them, so every
/// moment differs and there are pauses to cut at. The name's ending picks the container.
pub fn recording(dir: &Path, name: &str, seconds: u32) -> PathBuf {
    let path = dir.join(name);
    let sound = format!("aevalsrc='0.4*sin(2*PI*(200+t)*t)*lt(mod(t,2),1.6)':s=48000:d={seconds}");
    let made = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &sound,
        ])
        .args(["-ac", "1", "-b:a", "64k"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    path
}

/// The names of an MPEG-4 file's boxes, in the order they are in.
pub fn boxes(path: &Path) -> Vec<String> {
    let bytes = std::fs::read(path).unwrap();
    let mut names = Vec::new();
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        names.push(String::from_utf8_lossy(&bytes[at + 4..at + 8]).into_owned());
        at += size.max(8);
    }
    names
}
