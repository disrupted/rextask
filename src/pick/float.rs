use crate::rex::{Rex, View, caller_block, terminal_block};
use anyhow::{Result, anyhow, bail};
use serde_json::json;
use std::path::Path;

/// Picker size in cells when none is given.
pub const DEFAULT_SIZE: (u32, u32) = (100, 30);

const FALLBACK_BOUNDS: [f64; 4] = [0.2, 0.12, 0.6, 0.66];

/// Open the picker float over the caller's window: both panes, sized in
/// cells of the caller's terminal and centred a little above the middle.
pub fn open_float(dir: &Path, running: bool, size: (u32, u32)) -> Result<i32> {
    let rex = Rex::from_env()?;
    let view = rex.view()?;
    let bounds = caller_block()
        .and_then(|b| caller_bounds(&rex, &view, &b, size))
        .unwrap_or(FALLBACK_BOUNDS);

    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let dir = std::path::absolute(dir)?.to_string_lossy().into_owned();
    let pane = |label: &str, which: &str, focus: bool| {
        let mut command = vec![exe.clone(), "pick".into(), "--pane".into(), which.into()];
        command.extend(["--dir".into(), dir.clone()]);
        if focus {
            command.push("--focus".into());
        }
        // through the login shell, so the panes and their tasks get the user's PATH
        terminal_block(label, json!({ "cwd": dir, "command": command }))
    };
    let layout = json!({ "split": {
        "direction": "vertical",
        "ratio": 0.6,
        "before": pane("mise tasks", "tasks", false),
        "after": pane("task windows", "running", running),
    }});
    rex.new_layer(view.caller_window(), bounds, true, layout)?;
    Ok(0)
}

fn caller_bounds(rex: &Rex, view: &View, block: &str, size: (u32, u32)) -> Option<[f64; 4]> {
    let rect = view.node_of_block(block)?.rect?;
    let term = rex.terminal(block, "size", json!({})).ok()?;
    let term = (term["columns"].as_f64()?, term["rows"].as_f64()?);
    centered_bounds(rect, term, size)
}

/// Window fractions for `cols` x `rows` cells of a terminal that is `term`
/// cells big and covers `rect` of the window.
fn centered_bounds(
    rect: [f64; 4],
    (term_cols, term_rows): (f64, f64),
    (cols, rows): (u32, u32),
) -> Option<[f64; 4]> {
    if term_cols <= 0.0 || term_rows <= 0.0 {
        return None;
    }
    let w = (f64::from(cols) * rect[2] / term_cols).min(0.9);
    let h = (f64::from(rows) * rect[3] / term_rows).min(0.8);
    Some([(1.0 - w) / 2.0, (1.0 - h) / 3.0, w, h])
}

pub fn parse_size(s: &str) -> Result<(u32, u32)> {
    let (c, r) = s
        .split_once('x')
        .ok_or_else(|| anyhow!("bad size {s:?}, expected COLSxROWS"))?;
    let (c, r) = (c.trim().parse::<u32>()?, r.trim().parse::<u32>()?);
    if c == 0 || r == 0 {
        bail!("size {s:?} must be at least 1x1");
    }
    Ok((c, r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("100x30").unwrap(), (100, 30));
        assert_eq!(parse_size(" 80 x 24 ").unwrap(), (80, 24));
        for bad in ["100", "0x30", "ax3", "100x-1"] {
            assert!(parse_size(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn centers_a_little_above_the_middle() {
        let b = centered_bounds([0.0, 0.0, 1.0, 1.0], (200.0, 60.0), (100, 30)).unwrap();
        assert_eq!(b, [0.25, 0.5 / 3.0, 0.5, 0.5]);
    }

    #[test]
    fn caps_the_size_and_rejects_empty_terminals() {
        let b = centered_bounds([0.0, 0.0, 0.5, 1.0], (50.0, 20.0), (100, 30)).unwrap();
        assert_eq!((b[2], b[3]), (0.9, 0.8));
        assert!(centered_bounds([0.0, 0.0, 1.0, 1.0], (0.0, 20.0), (100, 30)).is_none());
    }
}
