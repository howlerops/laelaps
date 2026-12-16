//! `ListTasks` (M1A-005c, A2A §3.1.4): the caller's tasks of one agent, newest first, a page at
//! a time. The server keeps tasks as rows `(created_at_ms, task_id)` and projects each one; this
//! module is the pure part: the page size, the page token (where the next page starts), and the
//! filters that need the projected task (`status`, `statusTimestampAfter`, `historyLength`,
//! `includeArtifacts`).
//!
//! Projecting a task reads its thread, so one call projects at most [`MAX_PAGE_SIZE`] tasks.
//! With a status filter a page can come back short (even empty) with a `nextPageToken`: the
//! client keeps paging until the token is empty.

use protocol::a2a::rpc::{RpcError, codes};
use protocol::a2a::{ListTasksRequest, Task};

/// The page size when the client names none.
pub const DEFAULT_PAGE_SIZE: usize = 20;
/// The most tasks one call reads.
pub const MAX_PAGE_SIZE: usize = 50;

/// Where a page starts: strictly after this row, in newest-first order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub created_at_ms: i64,
    pub task_id: String,
}

impl Cursor {
    /// The opaque token: `{created_at_ms}.{task_id}`, hex-encoded.
    pub fn token(&self) -> String {
        format!("{}.{}", self.created_at_ms, self.task_id)
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    pub fn parse(token: &str) -> Result<Self, RpcError> {
        let bad = || {
            RpcError::new(
                codes::INVALID_PARAMS,
                "pageToken is not one this server gave",
            )
        };
        if !token.len().is_multiple_of(2) || token.len() > 512 {
            return Err(bad());
        }
        let bytes = (0..token.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&token[i..i + 2], 16))
            .collect::<Result<Vec<u8>, _>>()
            .map_err(|_| bad())?;
        let text = String::from_utf8(bytes).map_err(|_| bad())?;
        let (ms, task_id) = text.split_once('.').ok_or_else(bad)?;
        Ok(Self {
            created_at_ms: ms.parse().map_err(|_| bad())?,
            task_id: task_id.to_owned(),
        })
    }
}

/// The checked request.
#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub context_id: Option<String>,
    pub after: Option<Cursor>,
    pub page_size: usize,
    filter: ListTasksRequest,
}

impl Query {
    pub fn new(request: ListTasksRequest) -> Result<Self, RpcError> {
        let invalid = |what: &str| RpcError::new(codes::INVALID_PARAMS, what.to_owned());
        let page_size = match request.page_size {
            None | Some(0) => DEFAULT_PAGE_SIZE,
            Some(n) if n < 0 => return Err(invalid("pageSize is at least 1")),
            Some(n) => usize::try_from(n)
                .unwrap_or(MAX_PAGE_SIZE)
                .min(MAX_PAGE_SIZE),
        };
        if request.history_length.is_some_and(|n| n < 0) {
            return Err(invalid("historyLength is at least 0"));
        }
        if let Some(after) = request.status_timestamp_after.as_deref()
            && !looks_like_timestamp(after)
        {
            return Err(invalid("statusTimestampAfter is an ISO 8601 UTC time"));
        }
        let after = match request.page_token.as_deref() {
            None | Some("") => None,
            Some(token) => Some(Cursor::parse(token)?),
        };
        Ok(Self {
            context_id: request.context_id.clone().filter(|c| !c.is_empty()),
            after,
            page_size,
            filter: request,
        })
    }

    /// `true` when every row of a page is a task of the answer (no filter on the projection),
    /// so a total can be counted from rows alone.
    pub fn counts_rows(&self) -> bool {
        self.filter.status.is_none() && self.filter.status_timestamp_after.is_none()
    }

    /// The projected task as the answer lists it, or `None` when a filter leaves it out.
    pub fn keep(&self, mut task: Task) -> Option<Task> {
        if let Some(state) = self.filter.status
            && task.status.state != state
        {
            return None;
        }
        if let Some(after) = self.filter.status_timestamp_after.as_deref() {
            // Same format (millisecond UTC), so text order is time order.
            match task.status.timestamp.as_deref() {
                Some(at) if at > after => {}
                _ => return None,
            }
        }
        if !self.filter.include_artifacts.unwrap_or(false) {
            task.artifacts.clear();
        }
        if let Some(n) = self.filter.history_length {
            let n = usize::try_from(n).unwrap_or(0);
            let skip = task.history.len().saturating_sub(n);
            task.history.drain(..skip);
        }
        Some(task)
    }
}

fn looks_like_timestamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 20
        && bytes.len() <= 30
        && bytes[4] == b'-'
        && bytes[10] == b'T'
        && text.ends_with('Z')
        && bytes[..4].iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::a2a::{Message, Part, Role, TaskState, TaskStatus};

    fn task(state: TaskState, at: &str, history: usize) -> Task {
        Task {
            id: "t".into(),
            context_id: None,
            status: TaskStatus {
                state,
                message: None,
                timestamp: Some(at.into()),
            },
            artifacts: Vec::new(),
            history: (0..history)
                .map(|i| Message {
                    message_id: format!("m{i}"),
                    context_id: None,
                    task_id: None,
                    role: Role::Agent,
                    parts: vec![Part::text("x")],
                    metadata: None,
                    extensions: Vec::new(),
                    reference_task_ids: Vec::new(),
                })
                .collect(),
            metadata: None,
        }
    }

    fn request() -> ListTasksRequest {
        ListTasksRequest {
            tenant: None,
            context_id: None,
            status: None,
            page_size: None,
            page_token: None,
            history_length: None,
            status_timestamp_after: None,
            include_artifacts: None,
        }
    }

    #[test]
    fn a_token_names_the_row_it_follows() {
        let cursor = Cursor {
            created_at_ms: 1_765_000_000_123,
            task_id: "tk_a.b".into(),
        };
        assert_eq!(Cursor::parse(&cursor.token()).unwrap(), cursor);
        for bad in ["zz", "abc", "616263", &"00".repeat(300)] {
            assert!(Cursor::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn page_sizes_are_bounded() {
        assert_eq!(Query::new(request()).unwrap().page_size, DEFAULT_PAGE_SIZE);
        let big = ListTasksRequest {
            page_size: Some(1000),
            ..request()
        };
        assert_eq!(Query::new(big).unwrap().page_size, MAX_PAGE_SIZE);
        let negative = ListTasksRequest {
            page_size: Some(-1),
            ..request()
        };
        assert!(Query::new(negative).is_err());
        let bad_time = ListTasksRequest {
            status_timestamp_after: Some("yesterday".into()),
            ..request()
        };
        assert!(Query::new(bad_time).is_err());
    }

    #[test]
    fn filters_and_trims_apply_to_the_projected_task() {
        let query = Query::new(ListTasksRequest {
            status: Some(TaskState::Completed),
            status_timestamp_after: Some("2026-12-16T10:00:00.000Z".into()),
            history_length: Some(1),
            ..request()
        })
        .unwrap();
        assert!(!query.counts_rows());
        assert!(
            query
                .keep(task(TaskState::Working, "2026-12-16T11:00:00.000Z", 3))
                .is_none()
        );
        assert!(
            query
                .keep(task(TaskState::Completed, "2026-12-16T09:00:00.000Z", 3))
                .is_none()
        );
        let kept = query
            .keep(task(TaskState::Completed, "2026-12-16T11:00:00.000Z", 3))
            .unwrap();
        assert_eq!(kept.history.len(), 1);
        assert_eq!(kept.history[0].message_id, "m2");
        assert!(Query::new(request()).unwrap().counts_rows());
    }
}
