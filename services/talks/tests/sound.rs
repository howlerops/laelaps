//! Decoding real files with the real ffmpeg.
#![allow(clippy::unwrap_used)]

mod common;

use talks::sound::{Sound, SoundError, stated_length};

async fn decode(path: &std::path::Path) -> Result<Vec<f32>, SoundError> {
    let mut sound = Sound::open(path)?;
    let mut all = Vec::new();
    loop {
        let some = sound.next(100_000).await?;
        all.extend(&some);
        if some.len() < 100_000 {
            return Ok(all);
        }
    }
}

/// The fault knowledge-ops' reader had: a memo of this length, whose index comes after its sound,
/// did not decode at all.
#[tokio::test]
async fn a_memo_with_its_index_at_the_end_is_read_whole() {
    if !common::have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for seconds in [5, 30, 90] {
        let memo = common::recording(dir.path(), "memo.m4a", seconds);
        let boxes = common::boxes(&memo);
        let place = |name| boxes.iter().position(|b| b == name).unwrap();
        assert!(place("mdat") < place("moov"), "{boxes:?}");

        let samples = decode(&memo).await.unwrap();
        let expected = seconds as usize * 16_000;
        assert!(
            samples.len().abs_diff(expected) < 1_600,
            "{} of {expected}",
            samples.len()
        );
        assert!(samples.iter().any(|s| s.abs() > 0.2), "it is not silence");
        let stated = stated_length(&memo).await.unwrap();
        assert!(stated.abs_diff(u64::from(seconds) * 1000) < 100, "{stated}");
    }
}

#[tokio::test]
async fn other_recorders_files_are_read_too() {
    if !common::have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "a.wav",
        "a.webm",
        "a.mp3",
        "a.flac",
        "a.ogg",
        "odd name; -y.m4a",
    ] {
        let samples = decode(&common::recording(dir.path(), name, 3))
            .await
            .unwrap();
        assert!(
            samples.len().abs_diff(48_000) < 2_400,
            "{name}: {}",
            samples.len()
        );
    }
}

#[tokio::test]
async fn what_is_not_a_recording_is_refused() {
    if !common::have_ffmpeg() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    // A playlist that names a sound file next to it, and one that names an address.
    common::recording(dir.path(), "private.aac", 3);
    let local = b"#EXTM3U\n#EXT-X-TARGETDURATION:3\n#EXTINF:3,\nprivate.aac\n#EXT-X-ENDLIST\n";
    let remote = b"#EXTM3U\n#EXTINF:3,\nhttp://127.0.0.1:9/a.aac\n#EXT-X-ENDLIST\n";
    let list = b"ffconcat version 1.0\nfile private.aac\n";
    for path in [
        file("text.m4a", b"this is not a recording"),
        file("empty.m4a", b""),
        file("local.m4a", local),
        file("remote.m4a", remote),
        file("list.m4a", list),
        dir.path().join("missing.m4a"),
    ] {
        let refused = decode(&path).await.map(|samples| samples.len());
        assert!(
            matches!(refused, Err(SoundError::Unreadable(_))),
            "{path:?}: {refused:?}"
        );
    }
}
