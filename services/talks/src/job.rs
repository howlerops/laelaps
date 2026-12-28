//! What the hub and the reader say to each other. README.md has examples.

use serde::{Deserialize, Serialize};

use crate::reader::Part;

/// Read this recording. Signed as [`crate::sign::Purpose::Job`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    /// Names the reading. A job that is sent again while this one waits, runs or is done is the
    /// same job, and isn't read twice.
    pub id: String,
    /// Where the recording is. On the hub.
    pub recording: String,
    /// Where the reports go. On the hub.
    pub report_to: String,
    /// The `end_ms` of the last part the hub has, to go on after it.
    #[serde(default)]
    pub from_ms: u64,
}

/// Sent as the work goes on. Signed as [`crate::sign::Purpose::Report`]. One may arrive twice when
/// its answer was lost: a part is known by its job and its `start_ms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Report {
    /// The words of one stretch, in order. No segments: nobody spoke.
    Part {
        job: String,
        /// How long the recording says it is, if it does.
        total_ms: Option<u64>,
        #[serde(flatten)]
        part: Part,
    },
    /// Every part has been sent, and the hub took each of them. `end_ms` well short of
    /// `total_ms` is a recording that breaks off.
    Done {
        job: String,
        end_ms: u64,
        total_ms: Option<u64>,
    },
    Failed {
        job: String,
        why: Why,
        /// Whether sending the job again could work.
        again: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// It isn't a recording, or it is damaged.
    Unreadable,
    /// More than four hours.
    TooLong,
    /// More bytes than the reader takes.
    TooBig,
    /// The hub didn't hand the recording over. The link may be too old.
    NotFetched,
    /// The reader is being shut down.
    Stopped,
    /// Something is wrong with the reader itself.
    Reader,
}

impl Why {
    pub fn again(self) -> bool {
        matches!(self, Why::NotFetched | Why::Stopped | Why::Reader)
    }
}
