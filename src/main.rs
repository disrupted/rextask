mod exec;
mod follow;
mod osc;
mod pick;
mod plain;
mod rex;
mod run;
mod state;

use anyhow::{Result, bail};
use clap::{ArgAction, Parser, Subcommand};
use rex::{Rex, View};
use serde_json::json;
use state::Task;
use std::path::PathBuf;

/// Run tasks in native Rex floating windows.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run a command in a new floating window.
    Run {
        /// Display name (window label). Defaults to the command line.
        #[arg(short, long)]
        name: Option<String>,
        /// Grouping key for --replace. Defaults to the name.
        #[arg(short, long)]
        key: Option<String>,
        /// Close earlier, finished windows with the same key first.
        #[arg(short, long)]
        replace: bool,
        /// Working directory. Defaults to the current one.
        #[arg(short = 'C', long)]
        cwd: Option<PathBuf>,
        /// Window position and size as fractions: x,y,w,h.
        #[arg(long, env = "REXTASK_BOUNDS", value_parser = run::parse_bounds)]
        bounds: Option<[f64; 4]>,
        /// Start minimized to a capsule.
        #[arg(short, long)]
        minimized: bool,
        /// Focus the new window.
        #[arg(long, default_value_t = true, action = ArgAction::Set)]
        focus: bool,
        /// Stream the output here and exit with the task's status.
        #[arg(short, long)]
        follow: bool,
        /// Wait for the task and exit with its status, without output.
        #[arg(short, long, conflicts_with = "follow")]
        wait: bool,
        /// With --follow: strip escape sequences and resolve \r overwrites.
        #[arg(long)]
        plain: bool,
        /// Use this task id instead of generating one.
        #[arg(long)]
        id: Option<String>,
        /// Who started the task (shown in `ls`).
        #[arg(long)]
        origin: Option<String>,
        /// Print the created task as JSON.
        #[arg(long)]
        json: bool,
        #[arg(trailing_var_arg = true, required = true, value_name = "COMMAND")]
        command: Vec<String>,
    },
    /// Stream a task's output and exit with its status.
    Follow {
        id: String,
        #[arg(long)]
        plain: bool,
    },
    /// Wait for a task and exit with its status.
    Wait { id: String },
    /// Print a task's output so far as plain text.
    Log {
        id: String,
        /// Only the last N lines.
        #[arg(short = 'n', long)]
        tail: Option<usize>,
        /// Keep escape sequences (colors) instead of plain text.
        #[arg(long)]
        raw: bool,
    },
    /// List tasks, newest first.
    #[command(alias = "ls")]
    List {
        /// Include tasks from every session.
        #[arg(short, long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Restore a task's window and focus it.
    Show(Target),
    /// Minimize a task's window.
    Hide(Target),
    /// Show a minimized window, or minimize a visible one.
    Toggle(Target),
    /// Interrupt a running task (Ctrl-C).
    Stop(Target),
    /// Close task windows.
    Close {
        #[command(flatten)]
        target: Target,
        /// Close every finished task's window.
        #[arg(long, conflicts_with_all = ["id", "key"])]
        finished: bool,
    },
    /// Delete records of tasks whose window is gone.
    Prune,
    /// Open the picker float: mise tasks above, this session's task windows below.
    Pick {
        /// Project directory for mise tasks.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Start in the task windows pane.
        #[arg(long)]
        running: bool,
        /// Float size in cells of the calling terminal, COLSxROWS.
        #[arg(long, value_parser = pick::parse_size)]
        size: Option<(u32, u32)>,
        /// Internal: draw this pane here instead of opening the float.
        #[arg(long, value_enum, hide = true)]
        pane: Option<pick::Pane>,
        /// Internal: focus this pane on start.
        #[arg(long, hide = true)]
        focus: bool,
    },
    /// Internal: runs inside the Rex block.
    #[command(hide = true)]
    Exec {
        #[arg(long)]
        root: Option<PathBuf>,
        id: String,
    },
}

#[derive(clap::Args)]
struct Target {
    /// Task id or unique prefix. Defaults to the most recent open task.
    id: Option<String>,
    /// Pick the most recent open task with this key instead.
    #[arg(short, long)]
    key: Option<String>,
}

fn main() {
    let code = match real_main() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("rextask: {err:#}");
            1
        }
    };
    std::process::exit(code);
}

fn real_main() -> Result<i32> {
    match Cli::parse().cmd {
        Cmd::Exec { root, id } => {
            if let Some(root) = root {
                state::set_root(root);
            }
            exec::exec(&id)
        }
        Cmd::Run {
            name,
            key,
            replace,
            cwd,
            bounds,
            minimized,
            focus,
            follow,
            wait,
            plain,
            id,
            origin,
            json,
            command,
        } => {
            let rex = Rex::from_env()?;
            let task = run::run(
                &rex,
                run::RunOpts {
                    cmd: command,
                    name,
                    key,
                    replace,
                    cwd,
                    bounds: bounds.unwrap_or(run::DEFAULT_BOUNDS),
                    minimized,
                    focus,
                    id,
                    origin,
                    env: None,
                },
            )?;
            if json {
                println!("{}", task_json(&task, None));
            } else if !follow {
                println!("{}", task.id);
            }
            if follow || wait {
                return follow::follow(Some(rex), &task, plain, follow);
            }
            Ok(0)
        }
        Cmd::Follow { id, plain } => {
            follow::follow(Rex::from_env().ok(), &state::resolve(&id)?, plain, true)
        }
        Cmd::Wait { id } => {
            follow::follow(Rex::from_env().ok(), &state::resolve(&id)?, false, false)
        }
        Cmd::Log { id, tail, raw } => {
            let task = state::resolve(&id)?;
            let data = std::fs::read(task.log_path()).unwrap_or_default();
            let text = if raw {
                data
            } else {
                let mut p = plain::Plain::default();
                let mut out = Vec::new();
                p.feed(&data, &mut out);
                p.finish(&mut out);
                out
            };
            let text = String::from_utf8_lossy(&text);
            let lines: Vec<&str> = text.lines().collect();
            let start = tail.map_or(0, |n| lines.len().saturating_sub(n));
            for line in &lines[start..] {
                println!("{line}");
            }
            Ok(0)
        }
        Cmd::List { all, json } => list(all, json),
        Cmd::Show(t) => layer_op(t, |rex, layer, _| rex.set_layer_state(layer, false, true)),
        Cmd::Hide(t) => layer_op(t, |rex, layer, _| rex.set_layer_state(layer, true, false)),
        Cmd::Toggle(t) => layer_op(t, |rex, layer, view| {
            let minimized = view.layer(layer).is_some_and(|l| l.minimized());
            rex.set_layer_state(layer, !minimized, minimized)
        }),
        Cmd::Stop(t) => {
            let rex = Rex::from_env()?;
            let task = target(&rex, &rex.view()?, &t)?;
            let Some(block) = &task.block_id else {
                bail!("task {} has no block", task.id)
            };
            if task.exit().is_some() {
                // its window now reads keys, and ^C there means close
                bail!("task {} has already finished", task.id)
            }
            rex.terminal(block, "write", json!({ "data": "\u{3}" }))?;
            Ok(0)
        }
        Cmd::Close {
            target: t,
            finished,
        } => {
            let rex = Rex::from_env()?;
            let view = rex.view()?;
            let tasks = if finished {
                session_tasks(&rex, &view)
                    .filter(|t| t.exit().is_some())
                    .collect()
            } else {
                vec![target(&rex, &view, &t)?]
            };
            // a window already closed by --replace or by hand counts as closed
            for task in tasks {
                if let Some(layer) = open_layer(Some(&view), &task) {
                    rex.close_layer(&layer.layer_id)?;
                }
            }
            Ok(0)
        }
        Cmd::Pick {
            dir,
            running,
            size,
            pane,
            focus,
        } => {
            let dir = match dir {
                Some(d) => d,
                None => std::env::current_dir()?,
            };
            match pane {
                Some(pane) => pick::run(pane, dir, focus),
                None => pick::open_float(&dir, running, size.unwrap_or(pick::DEFAULT_SIZE)),
            }
        }
        Cmd::Prune => {
            let rex = Rex::from_env().ok();
            let view = rex.as_ref().and_then(|r| r.view().ok());
            for task in state::list() {
                let in_this_session = rex.as_ref().is_some_and(|r| r.session == task.session_id);
                let open = in_this_session && open_layer(view.as_ref(), &task).is_some();
                // Tasks of other sessions are only pruned once finished.
                if !open && (in_this_session || task.exit().is_some()) {
                    task.remove()?;
                }
            }
            Ok(0)
        }
    }
}

pub fn open_layer<'a>(view: Option<&'a View>, task: &Task) -> Option<&'a rex::Layer> {
    view?.layer(task.layer_id.as_deref()?)
}

/// Tasks of this session whose window is still open, newest first.
fn session_tasks<'a>(rex: &'a Rex, view: &'a View) -> impl Iterator<Item = Task> + 'a {
    state::list()
        .into_iter()
        .filter(move |t| t.session_id == rex.session && open_layer(Some(view), t).is_some())
}

fn target(rex: &Rex, view: &View, t: &Target) -> Result<Task> {
    if let Some(id) = &t.id {
        return state::resolve(id);
    }
    let found = match &t.key {
        Some(key) => session_tasks(rex, view).find(|task| &task.key == key),
        None => session_tasks(rex, view).next(),
    };
    found.ok_or_else(|| anyhow::anyhow!("no open task window"))
}

fn layer_op(t: Target, op: impl Fn(&Rex, &str, &View) -> Result<()>) -> Result<i32> {
    let rex = Rex::from_env()?;
    let view = rex.view()?;
    let task = target(&rex, &view, &t)?;
    let Some(layer) = open_layer(Some(&view), &task) else {
        bail!("the window of task {} is closed", task.id)
    };
    op(&rex, &layer.layer_id, &view)?;
    Ok(0)
}

/// (status, exit code, window state) of a task.
pub fn status(task: &Task, view: Option<&View>) -> (&'static str, Option<i32>, &'static str) {
    let window = match open_layer(view, task) {
        Some(l) if l.minimized() => "minimized",
        Some(_) => "open",
        None => "closed",
    };
    match task.exit() {
        Some(e) if e.code == 0 => ("ok", Some(0), window),
        Some(e) => ("failed", Some(e.code), window),
        None if window != "closed" => ("running", None, window),
        None => ("lost", None, window),
    }
}

fn task_json(task: &Task, view: Option<&View>) -> serde_json::Value {
    let (st, code, window) = status(task, view);
    let mut v = serde_json::to_value(task).unwrap_or_default();
    v["status"] = json!(st);
    v["exit_code"] = json!(code);
    v["window"] = json!(window);
    v["log"] = json!(task.log_path());
    if let Some(e) = task.exit() {
        v["started_at"] = json!(e.started_at);
        v["finished_at"] = json!(e.finished_at);
    }
    v
}

fn list(all: bool, as_json: bool) -> Result<i32> {
    let rex = Rex::from_env().ok();
    let view = rex.as_ref().and_then(|r| r.view().ok());
    let tasks: Vec<Task> = state::list()
        .into_iter()
        .filter(|t| all || rex.as_ref().is_none_or(|r| r.session == t.session_id))
        .collect();
    if as_json {
        let items: Vec<_> = tasks.iter().map(|t| task_json(t, view.as_ref())).collect();
        println!("{}", serde_json::to_string(&items)?);
        return Ok(0);
    }
    let now = state::now_ms();
    for t in &tasks {
        let (st, code, window) = status(t, view.as_ref());
        let st = match code {
            Some(c) if c != 0 => format!("{st}({c})"),
            _ => st.to_string(),
        };
        let age = (now.saturating_sub(t.created_at)) / 1000;
        let age = match age {
            0..60 => format!("{age}s"),
            60..3600 => format!("{}m", age / 60),
            3600..86400 => format!("{}h", age / 3600),
            _ => format!("{}d", age / 86400),
        };
        println!(
            "{:<12} {:<11} {:<9} {:>4}  {}",
            t.id, st, window, age, t.name
        );
    }
    Ok(0)
}
