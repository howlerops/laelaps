//! The microphone, with the calls of `record.*` in `ui/web-host.js`.
//!
//! The file is AAC in ADTS frames: each frame stands by itself, so what is there can be sent while
//! the recording goes on, and a recording whose app was closed is whole up to its last frame.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use nsh_core::prelude::*;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(target_vendor = "apple")]
use apple as system;
#[cfg(not(target_vendor = "apple"))]
mod none;
#[cfg(not(target_vendor = "apple"))]
use none as system;

/// What the recorder writes.
pub(crate) const TYPE: &str = "audio/aac";
/// The most one [`Recorder::part`] reads.
const PART_MAX: u64 = 8 * 1024 * 1024;

/// How far a recording is.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct Look {
    /// Bytes that are in the file.
    pub size: f64,
    pub seconds: f64,
    /// How loud it was since the last look, 0 to 1.
    pub level: f64,
    /// The system gives no sound (a call, another app).
    pub quiet: bool,
    pub ended: bool,
    /// Why it ended by itself: `interrupted` or `failed`.
    pub why: Option<String>,
}

/// A recording that began.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct Begun {
    pub id: String,
    pub r#type: String,
}

/// Where recordings are until the hub has them.
fn folder() -> Result<PathBuf, String> {
    let folder = nsh_core::prelude::data_dir()
        .ok_or("failed")?
        .join("recordings");
    std::fs::create_dir_all(&folder).map_err(|_| "failed")?;
    Ok(folder)
}

/// The file of recording `id`; `None` for anything that is not an id of [`Recorder::start`].
fn file_in(folder: &Path, id: &str) -> Option<PathBuf> {
    let digits = id.strip_prefix('r')?;
    (!digits.is_empty() && digits.len() <= 20 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| folder.join(format!("{id}.aac")))
}

/// The bytes `from` to `to` of a file, fewer where it ends before.
fn read_part(path: &Path, from: u64, to: u64) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(to.saturating_sub(from).min(PART_MAX))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The microphone. One recording at a time.
#[module]
pub struct Recorder;

#[module]
impl Recorder {
    /// Whether this device records.
    pub fn available() -> bool {
        system::available()
    }

    /// Asks for the microphone, the first time, and records. Rejects with `denied`, `none`, `busy`
    /// or `failed`, as the browser's recorder answers.
    pub async fn start() -> Result<Begun, String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |at| at.as_millis());
        let id = format!("r{now}");
        let path = file_in(&folder()?, &id).ok_or("failed")?;
        system::start(id.clone(), path).await?;
        Ok(Begun {
            id,
            r#type: TYPE.to_owned(),
        })
    }

    /// How far recording `id` is; `null` when this run of the app does not know it.
    pub async fn look(id: String) -> Option<Look> {
        let path = file_in(&folder().ok()?, &id)?;
        let size = std::fs::metadata(path).map_or(0, |file| file.len());
        system::look(id).await.map(|look| Look {
            size: size as f64,
            ..look
        })
    }

    /// The bytes `from` to `to` of recording `id`, in base64; fewer where it ends before.
    pub async fn part(id: String, from: f64, to: f64) -> Result<String, String> {
        let path = file_in(&folder()?, &id).ok_or("no such recording")?;
        read_part(&path, from.max(0.0) as u64, to.max(0.0) as u64)
            .map(|bytes| STANDARD.encode(bytes))
            .map_err(|error| error.to_string())
    }

    /// Ends recording `id`. Its last sound is in the file when this resolves.
    pub async fn stop(id: String) {
        system::stop(id).await;
    }

    /// Recording `id` is not needed any more: ends it and deletes its file.
    pub async fn close(id: String) {
        system::stop(id.clone()).await;
        system::forget(id.clone()).await;
        if let Some(path) = folder().ok().and_then(|folder| file_in(&folder, &id)) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Recordings an earlier run of the app left, the oldest first: all of them are still whole.
    pub fn left() -> Vec<String> {
        let Some(files) = folder()
            .ok()
            .and_then(|folder| std::fs::read_dir(folder).ok())
        else {
            return Vec::new();
        };
        let mut ids: Vec<String> = files
            .flatten()
            .filter_map(|file| Some(file.file_name().to_str()?.strip_suffix(".aac")?.to_owned()))
            .filter(|id| file_in(Path::new(""), id).is_some())
            .collect();
        ids.sort();
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_id_of_ours_names_a_file() {
        let at = Path::new("/recordings");
        assert_eq!(file_in(at, "r17"), Some(at.join("r17.aac")));
        for id in [
            "",
            "r",
            "17",
            "r1/../../x",
            "r1.aac",
            "rx",
            "../r1",
            "r123456789012345678901",
        ] {
            assert_eq!(file_in(at, id), None, "{id}");
        }
    }

    #[test]
    fn a_part_ends_where_the_file_does() {
        let path = std::env::temp_dir().join(format!("laelaps-part-{}", std::process::id()));
        std::fs::write(&path, b"0123456789").unwrap();
        assert_eq!(read_part(&path, 0, 4).unwrap(), b"0123");
        assert_eq!(read_part(&path, 8, 40).unwrap(), b"89");
        assert_eq!(read_part(&path, 10, 40).unwrap(), b"");
        assert_eq!(read_part(&path, 6, 2).unwrap(), b"");
        std::fs::remove_file(path).unwrap();
    }
}
