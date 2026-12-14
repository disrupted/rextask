//! `rextask run`: create a floating Rex window running a command.

use crate::exec::forwardable;
use crate::rex::{Rex, TERMINAL_FLAVOR};
use crate::state::{self, Task, now_ms};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct RunOpts {
    pub cmd: Vec<String>,
    pub name: Option<String>,
    pub key: Option<String>,
    pub replace: bool,
    pub cwd: Option<PathBuf>,
    pub bounds: [f64; 4],
    pub minimized: bool,
    pub focus: bool,
    pub id: Option<String>,
    pub origin: Option<String>,
    /// Environment to forward; defaults to this process's (e.g. a rerun reuses the original).
    pub env: Option<BTreeMap<String, String>>,
}

pub const DEFAULT_BOUNDS: [f64; 4] = [0.08, 0.06, 0.84, 0.82];

const PRUNE_AFTER_MS: u64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Deserialize)]
struct NewLayer {
    layer_id: String,
    block_ids: Vec<String>,
}

pub fn parse_bounds(s: &str) -> Result<[f64; 4]> {
    let parts: Vec<f64> = s
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .with_context(|| format!("bad bounds {s:?}, expected x,y,w,h"))?;
    let b: [f64; 4] = parts
        .try_into()
        .map_err(|_| anyhow!("bounds need 4 numbers: x,y,w,h"))?;
    if b[2] <= 0.0
        || b[3] <= 0.0
        || b[0] < 0.0
        || b[1] < 0.0
        || b[0] + b[2] > 1.0
        || b[1] + b[3] > 1.0
    {
        bail!("bounds {s:?} must fit inside the window (fractions 0..1)");
    }
    Ok(b)
}

fn default_name(cmd: &[String]) -> String {
    let joined = cmd.join(" ");
    if joined.chars().count() > 60 {
        joined.chars().take(59).collect::<String>() + "…"
    } else {
        joined
    }
}

pub fn run(rex: &Rex, opts: RunOpts) -> Result<Task> {
    if opts.cmd.is_empty() {
        bail!("no command given");
    }
    let cwd = match opts.cwd {
        Some(c) => std::path::absolute(c)?,
        None => std::env::current_dir()?,
    };
    let name = opts.name.unwrap_or_else(|| default_name(&opts.cmd));
    let key = opts.key.unwrap_or_else(|| name.clone());

    let view = rex.view()?;
    // Float over the window of the caller (e.g. Neovim's pane), not whatever is active.
    let window_id = std::env::var("REX_BLOCK")
        .ok()
        .and_then(|b| view.window_of_block(&b).map(|w| w.window_id.clone()))
        .or(view.active_window_id.clone());

    state::prune_finished(PRUNE_AFTER_MS, |t| {
        t.session_id == rex.session
            && t.layer_id
                .as_deref()
                .is_some_and(|l| view.layer(l).is_some())
    })?;

    if opts.replace {
        // Only finished ones: a sibling still running (e.g. parallel test runs) is kept.
        let same_key = |t: &Task| t.key == key && t.session_id == rex.session && t.exit().is_some();
        for old in state::list().into_iter().filter(same_key) {
            if let Some(layer) = old.layer_id.as_deref().filter(|l| view.layer(l).is_some()) {
                let _ = rex.close_layer(layer);
            }
        }
    }

    let env = opts
        .env
        .unwrap_or_else(|| std::env::vars().collect())
        .into_iter()
        .filter(|(k, _)| forwardable(k))
        .collect();
    let mut task = Task {
        id: opts.id.unwrap_or_else(state::new_id),
        name,
        key,
        cmd: opts.cmd,
        cwd,
        session_id: rex.session.clone(),
        window_id: window_id.clone(),
        layer_id: None,
        block_id: None,
        origin: opts.origin,
        created_at: now_ms(),
    };
    task.create(&env)?;

    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let mut args = json!({
        "bounds": opts.bounds,
        "focus": opts.focus && !opts.minimized,
        "layout": { "block": {
            "flavor": TERMINAL_FLAVOR,
            "label": format!("▶ {}", task.name),
            "options": {
                // login=false: with shell=none and a login default Rex loses the exit code.
                "shell": "none",
                "login": false,
                "cwd": task.cwd,
                "command": [exe, "exec", "--root", state::root(), task.id],
                "exit": { "on_completion": false },
            },
        }},
    });
    if let Some(w) = &window_id {
        args["window_id"] = json!(w);
    }
    let layer = match new_layer(rex, args) {
        Ok(layer) => layer,
        Err(err) => {
            let _ = task.remove();
            return Err(err);
        }
    };
    task.layer_id = Some(layer.layer_id);
    task.block_id = layer.block_ids.into_iter().next();
    task.save()?;

    if opts.minimized
        && let Some(layer) = &task.layer_id
    {
        rex.set_layer_state(layer, true, false)?;
    }
    Ok(task)
}

fn new_layer(rex: &Rex, args: serde_json::Value) -> Result<NewLayer> {
    let reply = rex.call("session.new_layer", args)?;
    let layer: NewLayer = serde_json::from_value(reply).context("parsing session.new_layer")?;
    if layer.block_ids.is_empty() {
        bail!("session.new_layer returned no block");
    }
    Ok(layer)
}
