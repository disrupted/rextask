//! On-disk task records: `$XDG_STATE_HOME/rextask/<id>/`.
//!
//! - `task.json`  what to run and where it lives in Rex (written by `run`)
//! - `env.json`   the caller's environment, forwarded into the block (0600)
//! - `output.log` raw terminal output, written live by `script`
//! - `exit.json`  exit status, written by `exec` once the command ends

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub name: String,
    /// Tasks sharing a key replace each other with `run --replace`.
    pub key: String,
    pub cmd: Vec<String>,
    pub cwd: PathBuf,
    pub session_id: String,
    #[serde(default)]
    pub window_id: Option<String>,
    #[serde(default)]
    pub layer_id: Option<String>,
    #[serde(default)]
    pub block_id: Option<String>,
    /// Who started it, e.g. `nvim`, `shell`, `picker`.
    #[serde(default)]
    pub origin: Option<String>,
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exit {
    pub code: i32,
    pub started_at: u64,
    pub finished_at: u64,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Pin the state root (`exec` gets it from `run`, since the block does not
/// inherit the caller's environment).
pub fn set_root(root: PathBuf) {
    let _ = ROOT.set(root);
}

pub fn root() -> PathBuf {
    ROOT.get_or_init(default_root).clone()
}

fn default_root() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".local/state")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("rextask")
}

/// Sortable, unique-enough id: base36 milliseconds + pid/nanos noise.
pub fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let noise = (nanos ^ std::process::id().rotate_left(16)) % (36 * 36 * 36);
    format!("{}{:0>3}", base36(now_ms()), base36(noise as u64))
}

/// Ids name directories, so they must not contain `/`, `.` or the like.
pub fn check_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !ok {
        bail!("invalid task id {id:?}: use 1-64 of a-z, 0-9, - and _");
    }
    Ok(())
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

fn write_atomic(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        f.write_all(data)?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

impl Task {
    pub fn dir(&self) -> PathBuf {
        root().join(&self.id)
    }
    pub fn log_path(&self) -> PathBuf {
        self.dir().join("output.log")
    }
    fn exit_path(&self) -> PathBuf {
        self.dir().join("exit.json")
    }

    /// Fails when a task with this id exists.
    pub fn create(&self, env: &BTreeMap<String, String>) -> Result<()> {
        check_id(&self.id)?;
        let mut dir = fs::DirBuilder::new();
        dir.mode(0o700);
        dir.recursive(true).create(root())?;
        dir.recursive(false)
            .create(self.dir())
            .with_context(|| format!("creating task {}", self.id))?;
        write_atomic(
            &self.dir().join("env.json"),
            &serde_json::to_vec(env)?,
            0o600,
        )?;
        self.save()
    }

    pub fn save(&self) -> Result<()> {
        write_atomic(
            &self.dir().join("task.json"),
            &serde_json::to_vec_pretty(self)?,
            0o600,
        )
    }

    pub fn load(id: &str) -> Result<Self> {
        check_id(id)?;
        let path = root().join(id).join("task.json");
        let data = fs::read(&path).with_context(|| format!("no task {id}"))?;
        serde_json::from_slice(&data).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn env(&self) -> Result<BTreeMap<String, String>> {
        let data = fs::read(self.dir().join("env.json"))?;
        Ok(serde_json::from_slice(&data)?)
    }

    pub fn exit(&self) -> Option<Exit> {
        let data = fs::read(self.exit_path()).ok()?;
        serde_json::from_slice(&data).ok()
    }

    pub fn write_exit(&self, exit: &Exit) -> Result<()> {
        write_atomic(&self.exit_path(), &serde_json::to_vec(exit)?, 0o600)
    }

    pub fn remove(&self) -> Result<()> {
        fs::remove_dir_all(self.dir())?;
        Ok(())
    }
}

/// All tasks, newest first.
pub fn list() -> Vec<Task> {
    let mut tasks: Vec<Task> = fs::read_dir(root())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Task::load(&e.file_name().to_string_lossy()).ok())
        .collect();
    tasks.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
    tasks
}

/// Delete finished tasks that ended more than `age_ms` ago, except `keep`.
pub fn prune_finished(age_ms: u64, keep: impl Fn(&Task) -> bool) -> Result<()> {
    let cutoff = now_ms().saturating_sub(age_ms);
    for task in list() {
        if task.exit().is_some_and(|e| e.finished_at < cutoff) && !keep(&task) {
            task.remove()?;
        }
    }
    Ok(())
}

/// Resolve an id or unique id prefix.
pub fn resolve(id: &str) -> Result<Task> {
    if let Ok(t) = Task::load(id) {
        return Ok(t);
    }
    let matches: Vec<Task> = list()
        .into_iter()
        .filter(|t| t.id.starts_with(id))
        .collect();
    match matches.len() {
        1 => Ok(matches.into_iter().next().unwrap()),
        0 => bail!("no task matches {id:?}"),
        n => bail!("{n} tasks match {id:?}, be more specific"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_ids_cannot_leave_the_state_dir() {
        for id in ["mxn6w31erm9", "nv67a1b2c", "build_1-a"] {
            assert!(check_id(id).is_ok(), "{id}");
        }
        for id in ["", "..", "a/b", "../x", "A", "a b", &"x".repeat(65)] {
            assert!(check_id(id).is_err(), "{id}");
        }
    }

    #[test]
    fn new_ids_are_valid() {
        check_id(&new_id()).unwrap();
    }

    #[test]
    fn base36_counts() {
        assert_eq!(base36(0), "0");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
        assert_eq!(base36(36 * 36 * 36 - 1), "zzz");
    }

    // The only test that touches the state root, which is set once per process.
    #[test]
    fn resolves_unique_prefixes() {
        let root = std::env::temp_dir().join(format!("rextask-test-{}", std::process::id()));
        set_root(root.clone());
        for id in ["abc1", "abc2", "xyz"] {
            let task = Task {
                id: id.into(),
                name: id.into(),
                key: id.into(),
                cmd: vec!["true".into()],
                cwd: "/".into(),
                session_id: "session:x".into(),
                window_id: None,
                layer_id: None,
                block_id: None,
                origin: None,
                created_at: 0,
            };
            task.create(&BTreeMap::new()).unwrap();
            assert!(task.create(&BTreeMap::new()).is_err(), "duplicate id");
        }
        assert_eq!(resolve("x").unwrap().id, "xyz");
        assert_eq!(resolve("abc1").unwrap().id, "abc1");
        assert!(resolve("abc").is_err());
        assert!(resolve("nope").is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
