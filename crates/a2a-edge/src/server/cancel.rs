//! `CancelTask` (M1A-005c, A2A §3.1.5): what a cancel does, by the task's state. A task that is
//! not final is cancelled through its thread (the runner's `RunError{cancelled}` ends it, so the
//! answer may still say `WORKING` until it does). Cancelling a cancelled task again answers the
//! task as it is, so a retried cancel is harmless; any other final task is
//! `TaskNotCancelableError`.

use protocol::a2a::TaskState;
use protocol::a2a::rpc::{A2aError, RpcError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cancel {
    /// Ask the thread to cancel it.
    Ask,
    /// Already cancelled: answer it as it is.
    AlreadyCanceled,
}

/// What to do with a cancel of a task in `state`.
pub fn decide(task_id: &str, state: TaskState) -> Result<Cancel, RpcError> {
    match state {
        TaskState::Canceled => Ok(Cancel::AlreadyCanceled),
        state if state.is_terminal() => Err(RpcError::a2a(
            A2aError::TaskNotCancelable,
            format!("task {task_id} has already ended"),
        )),
        _ => Ok(Cancel::Ask),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_has_its_answer() {
        assert_eq!(decide("t", TaskState::Working), Ok(Cancel::Ask));
        assert_eq!(decide("t", TaskState::Submitted), Ok(Cancel::Ask));
        assert_eq!(decide("t", TaskState::InputRequired), Ok(Cancel::Ask));
        assert_eq!(
            decide("t", TaskState::Canceled),
            Ok(Cancel::AlreadyCanceled)
        );
        for done in [TaskState::Completed, TaskState::Failed, TaskState::Rejected] {
            let error = decide("t", done).unwrap_err();
            assert_eq!(error.code, A2aError::TaskNotCancelable.code(), "{done:?}");
        }
    }
}
