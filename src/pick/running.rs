use super::{ACCENT, Ctx, Flow, PaneApp, bold, dim, help_line, scroll};
use crate::plain::Plain;
use crate::run::{self, RunOpts};
use crate::state::{self, Task, now_ms};
use crate::status::{Status, TaskState, WindowState};
use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde_json::json;
use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

/// Nerd Font codicons: nf-cod-pass, nf-cod-error.
const PASSED: &str = "\u{eab2}";
const FAILED: &str = "\u{eab8}";

struct Row {
    task: Task,
    state: TaskState,
    /// How long it ran, or has been running so far.
    took: String,
    last: String,
}

#[derive(Default)]
pub(super) struct RunningPane {
    rows: Vec<Row>,
    selected: usize,
    offset: usize,
    message: Option<String>,
}

/// Last non-empty line of a task's output.
fn last_line(task: &Task) -> String {
    let Ok(mut f) = std::fs::File::open(task.log_path()) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(16 * 1024)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let mut plain = Plain::default();
    let mut out = Vec::new();
    plain.feed(&buf, &mut out);
    plain.finish(&mut out);
    String::from_utf8_lossy(&out)
        .lines()
        .map(tidy)
        .rfind(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Drop the rules around summaries like pytest's `=== 28 passed in 0.86s ===`.
fn tidy(line: &str) -> &str {
    line.trim_matches(|c: char| c.is_whitespace() || "=-─━═*#~_".contains(c))
}

/// At most `width` columns of `s`, ending in `…` when cut.
fn clip(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        return s.to_string();
    }
    let mut out: String = s.chars().take(width.saturating_sub(1)).collect();
    if width > 0 {
        out.push('…');
    }
    out
}

/// `0.9s`, `12s`, `3m05s`, `2h10m`.
fn duration(ms: u64) -> String {
    let s = ms / 1000;
    match s {
        0..10 => format!("{:.1}s", ms as f64 / 1000.0),
        10..60 => format!("{s}s"),
        60..3600 => format!("{}m{:02}s", s / 60, s % 60),
        _ => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
    }
}

fn took(task: &Task, state: &TaskState) -> String {
    match &state.exit {
        Some(e) => duration(e.finished_at.saturating_sub(e.started_at)),
        None if state.status == Status::Running => {
            duration(now_ms().saturating_sub(task.created_at))
        }
        None => String::new(),
    }
}

impl RunningPane {
    fn current(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    fn rerun(&self, ctx: &Ctx) -> Result<Flow> {
        let Some(row) = self.current() else {
            return Ok(Flow::Continue);
        };
        let t = &row.task;
        ctx.launch(RunOpts {
            cmd: t.cmd.clone(),
            name: Some(t.name.clone()),
            key: Some(t.key.clone()),
            replace: true,
            cwd: Some(t.cwd.clone()),
            bounds: run::DEFAULT_BOUNDS,
            minimized: false,
            focus: true,
            id: None,
            origin: Some("picker".into()),
            env: Some(t.env()?),
        })?;
        Ok(Flow::Quit)
    }

    fn act(&mut self, ctx: &Ctx, what: Act) -> Result<Flow> {
        let Some(row) = self.current() else {
            return Ok(Flow::Continue);
        };
        let t = &row.task;
        let closed = row.state.window == WindowState::Closed;
        match what {
            Act::Show if closed => return self.rerun(ctx),
            Act::Show => {
                if let Some(layer) = &t.layer_id {
                    ctx.rex.set_layer_state(layer, false, true)?;
                }
                return Ok(Flow::Quit);
            }
            Act::Close => {
                if let Some(layer) = t.layer_id.as_deref().filter(|_| !closed) {
                    ctx.rex.close_layer(layer)?;
                }
            }
            Act::Stop => {
                let running = row.state.status == Status::Running;
                if let Some(block) = t.block_id.as_deref().filter(|_| running) {
                    ctx.rex
                        .terminal(block, "write", json!({ "data": "\u{3}" }))?;
                }
            }
            Act::CloseFinished => {
                for row in self
                    .rows
                    .iter()
                    .filter(|r| r.state.exit.is_some() && r.state.window != WindowState::Closed)
                {
                    if let Some(layer) = &row.task.layer_id {
                        let _ = ctx.rex.close_layer(layer);
                    }
                }
            }
        }
        self.tick(ctx);
        Ok(Flow::Continue)
    }
}

enum Act {
    Show,
    Close,
    Stop,
    CloseFinished,
}

impl PaneApp for RunningPane {
    fn tick_every(&self) -> Option<Duration> {
        Some(Duration::from_secs(1))
    }

    fn tick(&mut self, ctx: &Ctx) {
        let view = ctx.rex.view().ok();
        let keep = self.current().map(|r| r.task.id.clone());
        self.rows = state::list()
            .into_iter()
            .filter(|t| t.session_id == ctx.rex.session)
            .take(40)
            .map(|task| {
                let state = TaskState::of(&task, view.as_ref());
                Row {
                    took: took(&task, &state),
                    last: last_line(&task),
                    task,
                    state,
                }
            })
            .collect();
        if let Some(id) = keep
            && let Some(i) = self.rows.iter().position(|r| r.task.id == id)
        {
            self.selected = i;
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }

    fn draw(&mut self, f: &mut Frame, ctx: &Ctx) {
        let area = f.area();
        let [head, list, help] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let running = self
            .rows
            .iter()
            .filter(|r| r.state.status == Status::Running)
            .count();
        let title_style = if ctx.focused {
            bold().fg(ACCENT)
        } else {
            dim()
        };
        let mut head_spans = vec![Span::styled(" tasks", title_style)];
        head_spans.push(Span::styled(
            format!("  {running} running · {} total", self.rows.len()),
            dim(),
        ));
        if let Some(msg) = &self.message {
            head_spans.push(Span::styled(
                format!("  {msg}"),
                Style::default().fg(Color::Red),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(head_spans)), head);

        if self.rows.is_empty() {
            f.render_widget(Paragraph::new(Line::styled(" no tasks yet", dim())), list);
        }
        scroll(&mut self.offset, self.selected, list.height as usize);
        let name_w = self
            .rows
            .iter()
            .map(|r| r.task.name.chars().count())
            .max()
            .unwrap_or(0)
            .min(32);
        // room for the exit codes of failed tasks, if any
        let code_w = self
            .rows
            .iter()
            .filter_map(|r| r.state.failure().map(|c| c.to_string().len() + 1))
            .max()
            .unwrap_or(0);
        let took_w = self.rows.iter().map(|r| r.took.len()).max().unwrap_or(0);
        let lines: Vec<Line> = self
            .rows
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(list.height as usize)
            .map(|(i, r)| {
                let sel = i == self.selected && ctx.focused;
                let (icon, color) = match r.state.status {
                    Status::Running => (ctx.spinner(), Color::Yellow),
                    Status::Ok => (PASSED, Color::Green),
                    Status::Failed => (FAILED, Color::Red),
                    Status::Lost => ("?", Color::DarkGray),
                };
                let closed = r.state.window == WindowState::Closed;
                let name_style = match (sel, closed) {
                    (true, _) => bold(),
                    (false, true) => dim(),
                    _ => Style::default(),
                };
                let code = r
                    .state
                    .failure()
                    .map(|c| format!(" {c}"))
                    .unwrap_or_default();
                let name = clip(&r.task.name, name_w);
                // marker, icon + code, name, run time, gaps
                let used = 3 + 1 + code_w + 1 + name_w + 2 + took_w + 2;
                let last = clip(&r.last, (list.width as usize).saturating_sub(used));
                Line::from(vec![
                    if sel {
                        Span::styled(" ▌ ", Style::default().fg(ACCENT))
                    } else {
                        Span::raw("   ")
                    },
                    Span::styled(
                        format!("{icon}{code:<code_w$} "),
                        Style::default().fg(color),
                    ),
                    Span::styled(format!("{name:<name_w$}  "), name_style),
                    Span::styled(format!("{:>took_w$}  ", r.took), dim()),
                    Span::styled(last, dim().add_modifier(Modifier::ITALIC)),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), list);
        f.render_widget(
            Paragraph::new(help_line(&[
                ("enter", "show"),
                ("r", "rerun"),
                ("s", "stop"),
                ("x", "close"),
                ("X", "close finished"),
                ("tab", "mise"),
                ("esc", "close"),
            ])),
            help,
        );
    }

    fn key(&mut self, k: KeyEvent, ctx: &Ctx) -> Flow {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let res = match k.code {
            KeyCode::Esc | KeyCode::Char('q') => Ok(Flow::Quit),
            KeyCode::Char('c') if ctrl => Ok(Flow::Quit),
            KeyCode::Tab | KeyCode::BackTab => {
                ctx.focus_sibling();
                Ok(Flow::Continue)
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                Ok(Flow::Continue)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
                Ok(Flow::Continue)
            }
            KeyCode::Enter => self.act(ctx, Act::Show),
            KeyCode::Char('r') => self.rerun(ctx),
            KeyCode::Char('x') => self.act(ctx, Act::Close),
            KeyCode::Char('s') => self.act(ctx, Act::Stop),
            KeyCode::Char('X') => self.act(ctx, Act::CloseFinished),
            _ => Ok(Flow::Continue),
        };
        match res {
            Ok(flow) => {
                self.message = None;
                flow
            }
            Err(e) => {
                self.message = Some(format!("{e:#}"));
                Flow::Continue
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{clip, duration, tidy};

    #[test]
    fn duration_stays_short() {
        assert_eq!(duration(860), "0.9s");
        assert_eq!(duration(12_400), "12s");
        assert_eq!(duration(185_000), "3m05s");
        assert_eq!(duration(7_800_000), "2h10m");
    }

    #[test]
    fn tidy_strips_summary_rules() {
        assert_eq!(
            tidy("====== 28 passed in 0.86s ======"),
            "28 passed in 0.86s"
        );
        assert_eq!(
            tidy("[lint] $ cargo fmt --check"),
            "[lint] $ cargo fmt --check"
        );
        assert_eq!(tidy("──────"), "");
    }

    #[test]
    fn clip_marks_cut_text() {
        assert_eq!(clip("28 passed", 20), "28 passed");
        assert_eq!(clip("28 passed in 0.86s", 6), "28 pa…");
        assert_eq!(clip("abc", 0), "");
    }
}
