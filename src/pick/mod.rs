//! `rextask pick`: the ratatui picker.
//!
//! `rextask pick` opens one float holding two Rex panes: the top one runs
//! `pick --pane tasks` (fuzzy list of mise tasks), the bottom one
//! `pick --pane running` (this session's task windows). Each pane finds its
//! sibling through `session.view`. Tab hops between them, and closing either
//! closes the whole float.

mod float;
mod form;
mod running;
mod tasks;

pub use float::{DEFAULT_SIZE, open_float, parse_size};

use crate::rex::Rex;
use crate::run::{self, RunOpts};
use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::{
    self, DisableFocusChange, EnableFocusChange, Event, KeyEvent, KeyEventKind,
};
use ratatui::crossterm::execute;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Pane {
    Tasks,
    Running,
}

const ACCENT: Color = Color::Cyan;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}
fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

/// What the event loop does after a key.
#[derive(Debug, PartialEq, Eq)]
enum Flow {
    Continue,
    /// Close the whole picker float.
    Quit,
}

struct Ctx {
    rex: Rex,
    me: Option<String>,
    dir: PathBuf,
    focused: bool,
    started: Instant,
}

impl Ctx {
    fn focus_sibling(&self) {
        let (Some(me), Ok(view)) = (self.me.as_deref(), self.rex.view()) else {
            return;
        };
        let sibling = view
            .layer_of_block(me)
            .and_then(|l| l.blocks.iter().find(|b| b.block_id != me));
        if let Some(other) = sibling {
            let _ = self
                .rex
                .call("session.focus_block", json!({ "block_id": other.block_id }));
        }
    }

    fn close_float(&self) {
        let (Some(me), Ok(view)) = (self.me.as_deref(), self.rex.view()) else {
            return;
        };
        if let Some(layer) = view.layer_of_block(me) {
            let _ = self.rex.close_layer(&layer.layer_id);
        }
    }

    fn spinner(&self) -> &'static str {
        SPINNER[(self.started.elapsed().as_millis() / 100) as usize % SPINNER.len()]
    }

    fn launch(&self, opts: RunOpts) -> Result<()> {
        run::run(&self.rex, opts).map(drop)
    }
}

trait PaneApp {
    fn draw(&mut self, f: &mut Frame, ctx: &Ctx);
    fn key(&mut self, key: KeyEvent, ctx: &Ctx) -> Flow;
    fn tick(&mut self, _ctx: &Ctx) {}
    /// How often to call `tick`, after a first call on start. `None` never repeats it.
    fn tick_every(&self) -> Option<Duration> {
        None
    }
}

pub fn run(pane: Pane, dir: PathBuf, focus: bool) -> Result<i32> {
    let mut ctx = Ctx {
        rex: Rex::from_env()?,
        me: crate::rex::caller_block(),
        dir,
        focused: true,
        started: Instant::now(),
    };
    if focus && let Some(me) = &ctx.me {
        let _ = ctx
            .rex
            .call("session.focus_block", json!({ "block_id": me }));
    }
    let mut app: Box<dyn PaneApp> = match pane {
        Pane::Tasks => Box::new(tasks::TasksPane::load(&ctx.dir)),
        Pane::Running => Box::new(running::RunningPane::default()),
    };
    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableFocusChange);
    let result = (|| -> Result<()> {
        app.tick(&ctx);
        let mut last_tick = Instant::now();
        loop {
            if let Some(every) = app.tick_every()
                && last_tick.elapsed() >= every
            {
                app.tick(&ctx);
                last_tick = Instant::now();
            }
            terminal.draw(|f| app.draw(f, &ctx))?;
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    Event::Key(k) if k.kind != KeyEventKind::Release => {
                        if app.key(k, &ctx) == Flow::Quit {
                            return Ok(());
                        }
                    }
                    Event::FocusGained => ctx.focused = true,
                    Event::FocusLost => ctx.focused = false,
                    _ => {}
                }
            }
        }
    })();
    let _ = execute!(std::io::stdout(), DisableFocusChange);
    ratatui::restore();
    result?;
    ctx.close_float();
    Ok(0)
}

fn tilde(p: &Path) -> String {
    let s = p.to_string_lossy();
    let Some(home) = std::env::home_dir() else {
        return s.into_owned();
    };
    let home = home.to_string_lossy();
    match s.strip_prefix(home.as_ref()) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => s.into_owned(),
    }
}

fn prompt_line(label: &str, input: &str, ctx: &Ctx) -> Line<'static> {
    let label_style = if ctx.focused {
        bold().fg(ACCENT)
    } else {
        dim()
    };
    let mut spans = vec![
        Span::styled(format!(" {label} › "), label_style),
        Span::raw(input.to_string()),
    ];
    if ctx.focused {
        spans.push(Span::styled("▏", Style::default().fg(ACCENT)));
    }
    Line::from(spans)
}

fn help_line(items: &[(&str, &str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (i, (key, what)) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", dim()));
        }
        spans.push(Span::styled(
            key.to_string(),
            Style::default().fg(ACCENT).add_modifier(Modifier::DIM),
        ));
        spans.push(Span::styled(format!(" {what}"), dim()));
    }
    Line::from(spans)
}

/// Keep `selected` visible in a list of `height` rows.
fn scroll(offset: &mut usize, selected: usize, height: usize) {
    if height == 0 {
        return;
    }
    if selected < *offset {
        *offset = selected;
    } else if selected >= *offset + height {
        *offset = selected + 1 - height;
    }
}
