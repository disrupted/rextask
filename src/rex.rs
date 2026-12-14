//! Thin client for the Rex server API, shelling out to `rex api call`.

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const TERMINAL_FLAVOR: &str = "com.superlogical.terminal.shell";

pub struct Rex {
    bin: PathBuf,
    pub session: String,
}

impl Rex {
    /// Connect to the session this process runs in: `$REX_SESSION` when a
    /// caller sets it, else the session that holds `$REX_BLOCK`.
    pub fn from_env() -> Result<Self> {
        let var = |k| std::env::var(k).ok().filter(|s| !s.is_empty());
        let bin = find_rex();
        let session = match (var("REX_SESSION"), var("REX_BLOCK")) {
            (Some(session), _) => session,
            (None, Some(block)) => session_of(&bin, &block)?,
            (None, None) => bail!("not running inside Rex ($REX_BLOCK is not set)"),
        };
        Ok(Self { bin, session })
    }

    pub fn for_session(session: &str) -> Self {
        Self {
            bin: find_rex(),
            session: session.to_owned(),
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.stdin(Stdio::null());
        cmd
    }

    /// Call a server method. `session_id` is filled in when missing.
    pub fn call(&self, method: &str, mut args: Value) -> Result<Value> {
        if let Value::Object(map) = &mut args {
            map.entry("session_id")
                .or_insert_with(|| json!(self.session));
        }
        let out = self
            .command()
            .args([
                "api",
                "call",
                "-s",
                &self.session,
                method,
                &args.to_string(),
            ])
            .output()
            .with_context(|| format!("running {}", self.bin.display()))?;
        if !out.status.success() {
            bail!(
                "rex {method}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let text = text.trim();
        if text.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(text).with_context(|| format!("parsing reply of {method}"))
    }

    /// Call a terminal block method such as `write` or `format`.
    pub fn terminal(&self, block_id: &str, method: &str, args: Value) -> Result<Value> {
        self.call(
            &format!("com.superlogical.terminal.{method}"),
            json!({ "block_id": block_id, "args": args }),
        )
    }

    pub fn view(&self) -> Result<View> {
        let v = self.call("session.view", json!({}))?;
        serde_json::from_value(v).context("parsing session.view")
    }

    /// Block until the block's program ends or the block is gone. Returns Rex's
    /// error message, if any. The status is ignored: `exec` outlives the
    /// command, so it is never the task's.
    pub fn wait(&self, block_id: &str) -> Result<Option<String>> {
        let out = self
            .command()
            .args(["wait", "-s", &self.session, block_id])
            .stdout(Stdio::null())
            .output()
            .with_context(|| format!("running {}", self.bin.display()))?;
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Ok((!stderr.is_empty()).then_some(stderr))
    }

    /// Open a float over `window` (the active one when `None`).
    pub fn new_layer(
        &self,
        window: Option<&str>,
        bounds: [f64; 4],
        focus: bool,
        layout: Value,
    ) -> Result<NewLayer> {
        let mut args = json!({ "bounds": bounds, "focus": focus, "layout": layout });
        if let Some(w) = window {
            args["window_id"] = json!(w);
        }
        let reply = self.call("session.new_layer", args)?;
        let layer: NewLayer = serde_json::from_value(reply).context("parsing session.new_layer")?;
        if layer.block_ids.is_empty() {
            bail!("session.new_layer returned no block");
        }
        Ok(layer)
    }

    pub fn set_layer_state(&self, layer_id: &str, minimized: bool, focus: bool) -> Result<()> {
        let mut args = json!({
            "layer_id": layer_id,
            "state": if minimized { "minimized" } else { "normal" },
        });
        if focus && !minimized {
            args["focus"] = json!(true);
        }
        self.call("session.set_layer_state", args).map(|_| ())
    }

    pub fn close_layer(&self, layer_id: &str) -> Result<()> {
        self.call("session.close_layer", json!({ "layer_id": layer_id }))
            .map(|_| ())
    }

    pub fn set_block_label(&self, block_id: &str, label: &str) -> Result<()> {
        let label: String = label
            .chars()
            .filter(|c| !c.is_control())
            .take(128)
            .collect();
        self.call(
            "session.set_block_label",
            json!({ "block_id": block_id, "label": label }),
        )
        .map(|_| ())
    }
}

/// `-s` takes a block id, but API args need the real `session:` id.
fn session_of(bin: &Path, block: &str) -> Result<String> {
    let out = Command::new(bin)
        .stdin(Stdio::null())
        .args(["api", "call", "-s", block, "session.view", "{}"])
        .output()
        .with_context(|| format!("running {}", bin.display()))?;
    if !out.status.success() {
        bail!(
            "finding the session of {block}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let view: Value = serde_json::from_slice(&out.stdout).context("parsing session.view")?;
    view["session_id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("session.view of {block} has no session_id"))
}

fn find_rex() -> PathBuf {
    if let Some(p) = std::env::var_os("REXTASK_REX_BIN") {
        return p.into();
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::var_os("REX_BIN_DIR")
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::split_paths(&path))
        .map(|dir| dir.join("rex"))
        .find(|p| p.is_file());
    if let Some(p) = found {
        return p;
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::home_dir() {
        let app = home.join("Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS/rex");
        if app.is_file() {
            return app;
        }
    }
    PathBuf::from("rex")
}

/// A terminal block for `session.new_layer` layouts.
pub fn terminal_block(label: &str, options: Value) -> Value {
    json!({ "block": { "flavor": TERMINAL_FLAVOR, "label": label, "options": options } })
}

#[derive(Debug, Deserialize)]
pub struct NewLayer {
    pub layer_id: String,
    pub block_ids: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct View {
    #[serde(default)]
    pub active_window_id: Option<String>,
    #[serde(default)]
    pub windows: Vec<Window>,
}

#[derive(Debug, Deserialize)]
pub struct Window {
    pub window_id: String,
    #[serde(default)]
    pub layers: Vec<Layer>,
}

#[derive(Debug, Deserialize)]
pub struct Layer {
    pub layer_id: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub layout: Option<Node>,
    #[serde(default)]
    pub blocks: Vec<Block>,
}

#[derive(Debug, Deserialize)]
pub struct Block {
    pub block_id: String,
}

/// A layout node: a block or a split of two nodes. `rect` is a fraction of the window.
#[derive(Debug, Deserialize)]
pub struct Node {
    #[serde(default)]
    pub rect: Option<[f64; 4]>,
    #[serde(default)]
    pub block_id: Option<String>,
    #[serde(default)]
    pub split: Option<Box<Split>>,
}

#[derive(Debug, Deserialize)]
pub struct Split {
    pub before: Node,
    pub after: Node,
}

impl Node {
    fn find(&self, block_id: &str) -> Option<&Node> {
        if self.block_id.as_deref() == Some(block_id) {
            return Some(self);
        }
        let split = self.split.as_deref()?;
        split
            .before
            .find(block_id)
            .or_else(|| split.after.find(block_id))
    }
}

impl Layer {
    pub fn minimized(&self) -> bool {
        self.state.as_deref() == Some("minimized")
    }

    fn holds(&self, block_id: &str) -> bool {
        self.blocks.iter().any(|b| b.block_id == block_id)
    }
}

impl View {
    pub fn window_of_block(&self, block_id: &str) -> Option<&Window> {
        self.windows
            .iter()
            .find(|w| w.layers.iter().any(|l| l.holds(block_id)))
    }

    pub fn layer_of_block(&self, block_id: &str) -> Option<&Layer> {
        self.windows
            .iter()
            .flat_map(|w| &w.layers)
            .find(|l| l.holds(block_id))
    }

    pub fn node_of_block(&self, block_id: &str) -> Option<&Node> {
        self.layer_of_block(block_id)?
            .layout
            .as_ref()?
            .find(block_id)
    }

    pub fn layer(&self, layer_id: &str) -> Option<&Layer> {
        self.windows
            .iter()
            .flat_map(|w| &w.layers)
            .find(|l| l.layer_id == layer_id)
    }

    /// The window of the calling block (e.g. Neovim's), else the active one.
    pub fn caller_window(&self) -> Option<&str> {
        caller_block()
            .and_then(|b| self.window_of_block(&b))
            .map(|w| w.window_id.as_str())
            .or(self.active_window_id.as_deref())
    }
}

pub fn caller_block() -> Option<String> {
    std::env::var("REX_BLOCK").ok().filter(|b| !b.is_empty())
}
