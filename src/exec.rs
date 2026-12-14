//! `rextask exec <id>`: the program that runs *inside* the Rex block.
//!
//! It restores the caller's environment, runs the command under `script` so
//! the output is both shown on a real terminal and logged live, then records
//! the exit status, updates the block label and reports program status.

use crate::osc::{self, Status};
use crate::rex::Rex;
use crate::state::{Exit, Task, now_ms};
use anyhow::{Context, Result};
use ratatui::crossterm::terminal;
use std::collections::BTreeMap;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::process::Command;

/// Variables the block itself must own; never taken from the caller.
fn block_owned(key: &str) -> bool {
    key.starts_with("REX_")
        || matches!(
            key,
            "TERM" | "COLORTERM" | "TERM_PROGRAM" | "TERM_PROGRAM_VERSION" | "COLUMNS" | "LINES"
        )
}

/// Variables never worth forwarding from the caller.
pub fn forwardable(key: &str) -> bool {
    !block_owned(key) && !matches!(key, "PWD" | "OLDPWD" | "SHLVL" | "_")
}

extern "C" fn ignore_signal(_: libc::c_int) {}

/// Survive Ctrl-C/quit aimed at the foreground group so the exit status is
/// still recorded. A handler (unlike SIG_IGN) is reset for the child on exec.
fn survive_interrupts() {
    // SAFETY: a zeroed sigaction is valid, and the handler does nothing.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = ignore_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        for signal in [libc::SIGINT, libc::SIGQUIT] {
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

/// Raw mode for the lifetime of the guard.
struct RawMode;

impl RawMode {
    fn enable() -> std::io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

pub fn exec(id: &str) -> Result<i32> {
    let task = Task::load(id)?;
    let rex = Rex::for_session(&task.session_id);
    let block = crate::rex::caller_block();
    let label = |text: String| {
        if let Some(block) = &block {
            let _ = rex.set_block_label(block, &text);
        }
    };

    survive_interrupts();

    let mut env: BTreeMap<String, String> = task
        .env()
        .with_context(|| format!("reading the environment of task {id}"))?
        .into_iter()
        .filter(|(k, _)| !block_owned(k))
        .collect();
    for (k, v) in std::env::vars() {
        if block_owned(&k) {
            env.insert(k, v);
        }
    }

    label(format!("▶ {}", task.name));
    osc::report(&task.name, Status::Working);

    let started_at = now_ms();
    let mut cmd = script_command(&task, env.get("SHELL"));
    cmd.env_clear().envs(&env).current_dir(&task.cwd);
    if cfg!(not(target_os = "macos")) {
        // script -c runs the line with $SHELL, and shell_quote is POSIX.
        cmd.env("SHELL", "/bin/sh");
    }
    let code = match cmd.status() {
        Ok(status) => status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        Err(err) => {
            eprintln!("rextask: failed to start {:?}: {err}", task.cmd);
            127
        }
    };
    let finished_at = now_ms();
    if let Err(err) = task.write_exit(&Exit {
        code,
        started_at,
        finished_at,
    }) {
        eprintln!("rextask: recording the exit status: {err:#}");
    }

    let secs = (finished_at - started_at) as f64 / 1000.0;
    let summary = format!("exit {code} · {secs:.1}s");
    let mut out = std::io::stdout();
    let color = if code == 0 { "32" } else { "31" };
    let _ = write!(
        out,
        "\r\n\x1b[2m── \x1b[0;{color}m{}\x1b[0;2m · {summary} ──\x1b[0m\r\n",
        task.name
    );
    let _ = out.flush();

    if code == 0 {
        osc::report(&task.name, Status::Done(&summary));
        label(format!("✓ {}", task.name));
    } else {
        osc::report(&task.name, Status::Error(&summary));
        label(format!("✗ {} ({code})", task.name));
    }

    if block.is_some() && std::io::stdin().is_terminal() {
        let _ = write!(out, "\x1b[2mq/esc close · \\ minimize\x1b[0m");
        let _ = out.flush();
        finished_keys(&rex, id);
    }
    Ok(code)
}

/// After the run, keep the window and act on single keys. Closing goes through
/// the API, so Rex doesn't ask to confirm like it does for ⌘W on a finished program.
fn finished_keys(rex: &Rex, id: &str) {
    let Ok(_raw) = RawMode::enable() else {
        return;
    };
    let mut stdin = std::io::stdin().lock();
    let mut buf = [0u8; 64];
    loop {
        let n = match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        // Saved by `run` once Rex replied, so possibly after exec started.
        let Some(layer) = Task::load(id).ok().and_then(|t| t.layer_id) else {
            continue;
        };
        match &buf[..n] {
            // a lone Esc; arrow keys and focus reports start with Esc too
            b"q" | b"\x1b" | b"\x03" | b"\x04" => {
                if rex.close_layer(&layer).is_err() {
                    break;
                }
            }
            b"\\" | b"m" => {
                let _ = rex.set_layer_state(&layer, true, false);
            }
            _ => {}
        }
    }
}

/// `script` gives the command a pty of its own and tees everything it prints
/// into the log, flushed as it arrives.
fn script_command(task: &Task, shell: Option<&String>) -> Command {
    let log = task.log_path();
    if cfg!(target_os = "macos") {
        let mut cmd = Command::new("/usr/bin/script");
        cmd.arg("-q").arg("-F").arg(&log).args(&task.cmd);
        cmd
    } else {
        // util-linux: -f flush, -e propagate exit code, -c through $SHELL
        let mut cmd = Command::new("script");
        let mut line = String::new();
        if let Some(shell) = shell {
            line = format!("SHELL={} ", shell_quote(shell));
        }
        line.push_str("exec ");
        line.push_str(
            &task
                .cmd
                .iter()
                .map(|a| shell_quote(a))
                .collect::<Vec<_>>()
                .join(" "),
        );
        cmd.args(["-q", "-f", "-e", "-c", &line]).arg(&log);
        cmd
    }
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_only_when_needed() {
        assert_eq!(shell_quote("cargo"), "cargo");
        assert_eq!(shell_quote("--bounds=0.1,0.2"), "--bounds=0.1,0.2");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn keeps_the_blocks_terminal_variables() {
        for key in ["PATH", "VIRTUAL_ENV", "NVIM"] {
            assert!(forwardable(key), "{key}");
        }
        for key in ["REX_BLOCK", "TERM", "COLUMNS", "PWD", "SHLVL", "_"] {
            assert!(!forwardable(key), "{key}");
        }
    }
}
