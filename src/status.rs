//! What a task is doing, from its exit record and its window in Rex.

use crate::rex::{Layer, View};
use crate::state::{Exit, Task};
use serde::Serialize;
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Ok,
    Failed,
    /// Never finished, and its window is gone.
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowState {
    Open,
    Minimized,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskState {
    pub status: Status,
    pub window: WindowState,
    pub exit: Option<Exit>,
}

/// The task's window, if it is still open.
pub fn open_layer<'a>(view: Option<&'a View>, task: &Task) -> Option<&'a Layer> {
    view?.layer(task.layer_id.as_deref()?)
}

impl TaskState {
    /// `view` is `None` outside Rex, where every window counts as closed.
    pub fn of(task: &Task, view: Option<&View>) -> Self {
        let window = match open_layer(view, task) {
            Some(l) if l.minimized() => WindowState::Minimized,
            Some(_) => WindowState::Open,
            None => WindowState::Closed,
        };
        Self::new(task.exit(), window)
    }

    fn new(exit: Option<Exit>, window: WindowState) -> Self {
        let status = match &exit {
            Some(e) if e.code == 0 => Status::Ok,
            Some(_) => Status::Failed,
            None if window != WindowState::Closed => Status::Running,
            None => Status::Lost,
        };
        Self {
            status,
            window,
            exit,
        }
    }

    pub fn code(&self) -> Option<i32> {
        self.exit.as_ref().map(|e| e.code)
    }

    /// The exit code, only when it is an error.
    pub fn failure(&self) -> Option<i32> {
        self.code().filter(|&c| c != 0)
    }
}

/// A task as `list --json` and `run --json` print it.
#[derive(Serialize)]
pub struct TaskInfo<'a> {
    #[serde(flatten)]
    task: &'a Task,
    status: Status,
    exit_code: Option<i32>,
    window: WindowState,
    log: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    finished_at: Option<u64>,
}

impl<'a> TaskInfo<'a> {
    pub fn new(task: &'a Task, state: &TaskState) -> Self {
        Self {
            task,
            status: state.status,
            exit_code: state.code(),
            window: state.window,
            log: task.log_path(),
            started_at: state.exit.as_ref().map(|e| e.started_at),
            finished_at: state.exit.as_ref().map(|e| e.finished_at),
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Running => "running",
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Lost => "lost",
        })
    }
}

impl fmt::Display for WindowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Open => "open",
            Self::Minimized => "minimized",
            Self::Closed => "closed",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit(code: i32) -> Option<Exit> {
        Some(Exit {
            code,
            started_at: 0,
            finished_at: 1,
        })
    }

    #[test]
    fn status_follows_exit_and_window() {
        let status = |e, w| TaskState::new(e, w).status;
        assert_eq!(status(exit(0), WindowState::Closed), Status::Ok);
        assert_eq!(status(exit(2), WindowState::Open), Status::Failed);
        assert_eq!(status(None, WindowState::Minimized), Status::Running);
        assert_eq!(status(None, WindowState::Closed), Status::Lost);
    }

    #[test]
    fn only_nonzero_codes_are_failures() {
        assert_eq!(TaskState::new(exit(0), WindowState::Open).failure(), None);
        assert_eq!(
            TaskState::new(exit(3), WindowState::Open).failure(),
            Some(3)
        );
    }
}
