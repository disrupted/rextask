//! `rextask pick`: the ratatui picker.
//!
//! `rextask pick` opens one float holding two real Rex panes, like axel's
//! launcher: the top one runs `pick --pane tasks` (fuzzy list of mise tasks),
//! the bottom one `pick --pane running` (this session's task windows). Each
//! pane finds its sibling through `session.view`; Tab hops between them and
//! closing either closes the whole float.

use crate::plain::Plain;
use crate::rex::{Rex, TERMINAL_FLAVOR, View};
use crate::run::{self, RunOpts};
use crate::state::{self, Task, now_ms};
use anyhow::Result;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ratatui::Frame;
use ratatui::crossterm::event::{
    self, DisableFocusChange, EnableFocusChange, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use ratatui::crossterm::execute;
use ratatui::layout::{Alignment, Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Pane {
    Tasks,
    Running,
}

const ACCENT: Color = Color::Cyan;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// Nerd Font codicons: nf-cod-pass, nf-cod-error.
const PASSED: &str = "\u{eab2}";
const FAILED: &str = "\u{eab8}";

fn dim() -> Style {
    Style::default().add_modifier(Modifier::DIM)
}
fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

struct Ctx {
    rex: Rex,
    me: Option<String>,
    dir: PathBuf,
    focused: bool,
    started: Instant,
}

impl Ctx {
    /// The float this pane lives in: (layer id, its blocks).
    fn own_layer(&self, view: &View) -> Option<(String, Vec<String>)> {
        let me = self.me.as_deref()?;
        view.windows
            .iter()
            .flat_map(|w| &w.layers)
            .find(|l| l.blocks.iter().any(|b| b.block_id == me))
            .map(|l| {
                (
                    l.layer_id.clone(),
                    l.blocks.iter().map(|b| b.block_id.clone()).collect(),
                )
            })
    }

    fn focus_sibling(&self) {
        let Ok(view) = self.rex.view() else { return };
        let Some((_, blocks)) = self.own_layer(&view) else {
            return;
        };
        if let Some(other) = blocks
            .iter()
            .find(|b| Some(b.as_str()) != self.me.as_deref())
        {
            let _ = self
                .rex
                .call("session.focus_block", json!({ "block_id": other }));
        }
    }

    /// Close the whole picker float (or just exit when not in one).
    fn quit(&self) -> ! {
        ratatui::restore();
        if let Ok(view) = self.rex.view()
            && let Some((layer, _)) = self.own_layer(&view)
        {
            let _ = self.rex.close_layer(&layer);
        }
        std::process::exit(0)
    }

    fn spinner(&self) -> &'static str {
        SPINNER[(self.started.elapsed().as_millis() / 100) as usize % SPINNER.len()]
    }

    fn launch(&self, opts: RunOpts) -> Result<()> {
        run::run(&self.rex, opts)?;
        self.quit()
    }
}

trait PaneApp {
    fn draw(&mut self, f: &mut Frame, ctx: &Ctx);
    fn key(&mut self, key: KeyEvent, ctx: &Ctx);
    fn tick(&mut self, _ctx: &Ctx) {}
    fn tick_every(&self) -> Duration {
        Duration::from_secs(3600)
    }
}

/// Picker size in cells when none is given.
pub const DEFAULT_SIZE: (u32, u32) = (100, 30);

/// Open the picker float over the caller's window: both panes, sized in
/// cells of the caller's terminal and centred a little above the middle.
pub fn open_float(dir: &Path, running: bool, size: (u32, u32)) -> Result<i32> {
    let rex = Rex::from_env()?;
    let view = rex.call("session.view", json!({}))?;
    let caller = std::env::var("REX_BLOCK").ok().filter(|b| !b.is_empty());
    let window = caller
        .as_deref()
        .and_then(|b| window_of(&view, b))
        .or_else(|| view["active_window_id"].as_str().map(str::to_owned));
    let bounds = caller
        .as_deref()
        .and_then(|b| centered_bounds(&rex, &view, b, size))
        .unwrap_or([0.2, 0.12, 0.6, 0.66]);

    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let dir = std::path::absolute(dir)?.to_string_lossy().into_owned();
    let pane = |label: &str, which: &str, focus: bool| {
        let mut command = vec![exe.clone(), "pick".into(), "--pane".into(), which.into()];
        command.extend(["--dir".into(), dir.clone()]);
        if focus {
            command.push("--focus".into());
        }
        json!({ "block": {
            "flavor": TERMINAL_FLAVOR,
            "label": label,
            // through the login shell, so the panes and their tasks get the user's PATH
            "options": { "cwd": dir, "command": command },
        }})
    };
    let mut args = json!({
        "bounds": bounds,
        "focus": true,
        "layout": { "split": {
            "direction": "vertical",
            "ratio": 0.6,
            "before": pane("mise tasks", "tasks", false),
            "after": pane("task windows", "running", running),
        }},
    });
    if let Some(w) = window {
        args["window_id"] = json!(w);
    }
    rex.call("session.new_layer", args)?;
    Ok(0)
}

/// The layout node of `block` in the raw `session.view` reply, with its window.
fn find_node<'a>(view: &'a Value, block: &str) -> Option<(&'a Value, &'a Value)> {
    fn walk<'a>(node: &'a Value, block: &str) -> Option<&'a Value> {
        if node["block_id"].as_str() == Some(block) {
            return Some(node);
        }
        // indexing a missing key yields Null, so stop where there's no split
        let split = node.get("split")?;
        walk(&split["before"], block).or_else(|| walk(&split["after"], block))
    }
    view["windows"].as_array()?.iter().find_map(|w| {
        w["layers"]
            .as_array()?
            .iter()
            .find_map(|l| walk(&l["layout"], block))
            .map(|n| (w, n))
    })
}

fn window_of(view: &Value, block: &str) -> Option<String> {
    let (w, _) = find_node(view, block)?;
    w["window_id"].as_str().map(str::to_owned)
}

/// Window fractions for `cols` x `rows` cells of `block`'s terminal.
fn centered_bounds(
    rex: &Rex,
    view: &Value,
    block: &str,
    (cols, rows): (u32, u32),
) -> Option<[f64; 4]> {
    let (_, node) = find_node(view, block)?;
    let rect = node["rect"].as_array()?;
    let (rw, rh) = (rect.get(2)?.as_f64()?, rect.get(3)?.as_f64()?);
    let size = rex.terminal(block, "size", json!({})).ok()?;
    let (tc, tr) = (size["columns"].as_f64()?, size["rows"].as_f64()?);
    if tc <= 0.0 || tr <= 0.0 {
        return None;
    }
    let w = (cols as f64 * rw / tc).min(0.9);
    let h = (rows as f64 * rh / tr).min(0.8);
    Some([(1.0 - w) / 2.0, (1.0 - h) / 3.0, w, h])
}

pub fn parse_size(s: &str) -> Result<(u32, u32)> {
    let (c, r) = s
        .split_once('x')
        .ok_or_else(|| anyhow::anyhow!("bad size {s:?}, expected COLSxROWS"))?;
    let (c, r) = (c.trim().parse::<u32>()?, r.trim().parse::<u32>()?);
    if c == 0 || r == 0 {
        anyhow::bail!("size {s:?} must be at least 1x1");
    }
    Ok((c, r))
}

pub fn run(pane: Pane, dir: PathBuf, focus: bool) -> Result<i32> {
    let ctx = Ctx {
        rex: Rex::from_env()?,
        me: std::env::var("REX_BLOCK").ok(),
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
        Pane::Tasks => Box::new(TasksPane::load(&ctx.dir)),
        Pane::Running => Box::new(RunningPane::default()),
    };
    let mut ctx = ctx;
    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableFocusChange);
    let result = (|| -> Result<()> {
        let mut last_tick: Option<Instant> = None;
        loop {
            if last_tick.is_none_or(|t| t.elapsed() >= app.tick_every()) {
                app.tick(&ctx);
                last_tick = Some(Instant::now());
            }
            terminal.draw(|f| app.draw(f, &ctx))?;
            if event::poll(Duration::from_millis(100))? {
                match event::read()? {
                    Event::Key(k) if k.kind != KeyEventKind::Release => app.key(k, &ctx),
                    Event::FocusGained => ctx.focused = true,
                    Event::FocusLost => ctx.focused = false,
                    _ => {}
                }
            }
        }
    })();
    let _ = execute!(std::io::stdout(), DisableFocusChange);
    ratatui::restore();
    result.map(|_| 0)
}

fn tilde(p: &Path) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let s = p.to_string_lossy();
    match s.strip_prefix(&home) {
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

// ---------------------------------------------------------------- mise tasks

#[derive(Deserialize)]
struct MiseTask {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    source: Option<PathBuf>,
    /// Scripts, or `{ task = "x" }` / `{ tasks = [..] }` steps.
    #[serde(default)]
    run: Value,
    #[serde(default)]
    file: Option<PathBuf>,
    #[serde(default)]
    usage: Option<String>,
    #[serde(default)]
    hide: bool,
}

impl MiseTask {
    fn description(&self) -> &str {
        self.description.as_deref().unwrap_or("")
    }

    fn run_lines(&self) -> Vec<String> {
        let steps = match &self.run {
            Value::Array(steps) => steps.as_slice(),
            Value::Null => &[],
            step => std::slice::from_ref(step),
        };
        steps
            .iter()
            .flat_map(|step| match step {
                Value::String(s) => s.lines().map(str::to_owned).collect(),
                Value::Object(o) => {
                    let tasks: Vec<&str> = match (o.get("task"), o.get("tasks")) {
                        (Some(Value::String(t)), _) => vec![t.as_str()],
                        (_, Some(Value::Array(ts))) => {
                            ts.iter().filter_map(Value::as_str).collect()
                        }
                        _ => vec![],
                    };
                    if tasks.is_empty() {
                        vec![step.to_string()]
                    } else {
                        vec![format!("mise run {}", tasks.join(" ::: "))]
                    }
                }
                other => vec![other.to_string()],
            })
            .collect()
    }
}

/// Tasks from `mise tasks ls --json`, skipping entries this version can't read.
fn parse_tasks(json: &[u8]) -> serde_json::Result<Vec<MiseTask>> {
    let raw: Vec<Value> = serde_json::from_slice(json)?;
    Ok(raw
        .into_iter()
        .filter_map(|v| serde_json::from_value::<MiseTask>(v).ok())
        .filter(|t| !t.hide)
        .collect())
}

struct Match {
    task: usize,
    /// Matched char positions inside the name, for highlighting.
    hits: Vec<u32>,
}

struct TasksPane {
    tasks: Vec<MiseTask>,
    error: Option<String>,
    query: String,
    matches: Vec<Match>,
    selected: usize,
    offset: usize,
    /// Some while editing extra arguments for the selected task.
    args: Option<String>,
    matcher: Matcher,
}

impl TasksPane {
    fn load(dir: &Path) -> Self {
        let (tasks, error) = match std::process::Command::new("mise")
            .args(["tasks", "ls", "--local", "--all", "--json"])
            .current_dir(dir)
            .output()
        {
            Ok(out) if out.status.success() => match parse_tasks(&out.stdout) {
                Ok(t) => (t, None),
                Err(e) => (vec![], Some(format!("unexpected `mise tasks` output: {e}"))),
            },
            Ok(out) => (
                vec![],
                Some(String::from_utf8_lossy(&out.stderr).trim().to_string()),
            ),
            Err(e) => (vec![], Some(format!("can't run mise: {e}"))),
        };
        let mut pane = Self {
            tasks,
            error,
            query: String::new(),
            matches: vec![],
            selected: 0,
            offset: 0,
            args: None,
            matcher: Matcher::new(Config::DEFAULT),
        };
        pane.refilter();
        pane
    }

    fn refilter(&mut self) {
        let pattern = Pattern::parse(&self.query, CaseMatching::Smart, Normalization::Smart);
        let mut buf = Vec::new();
        let mut scored: Vec<(u32, Match)> = Vec::new();
        for (i, t) in self.tasks.iter().enumerate() {
            let hay = format!("{} {}", t.name, t.description());
            let mut hits = Vec::new();
            if let Some(score) =
                pattern.indices(Utf32Str::new(&hay, &mut buf), &mut self.matcher, &mut hits)
            {
                let name_len = t.name.chars().count() as u32;
                hits.sort_unstable();
                hits.dedup();
                hits.retain(|&h| h < name_len);
                scored.push((score, Match { task: i, hits }));
            }
        }
        if !self.query.is_empty() {
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.task.cmp(&b.1.task)));
        }
        self.matches = scored.into_iter().map(|(_, m)| m).collect();
        self.selected = 0;
        self.offset = 0;
    }

    /// The line being edited: the args prompt when open, else the query.
    fn input(&mut self) -> &mut String {
        match &mut self.args {
            Some(args) => args,
            None => &mut self.query,
        }
    }

    fn current(&self) -> Option<&MiseTask> {
        self.matches.get(self.selected).map(|m| &self.tasks[m.task])
    }

    fn launch(&self, ctx: &Ctx, minimized: bool) -> Result<()> {
        let Some(task) = self.current() else {
            return Ok(());
        };
        let mut cmd = vec!["mise".to_string(), "run".into(), task.name.clone()];
        if let Some(args) = &self.args {
            cmd.extend(args.split_whitespace().map(str::to_owned));
        }
        ctx.launch(RunOpts {
            cmd,
            name: Some(format!("mise {}", task.name)),
            key: None,
            replace: true,
            cwd: Some(ctx.dir.clone()),
            bounds: run::DEFAULT_BOUNDS,
            minimized,
            focus: !minimized,
            id: None,
            origin: Some("picker".into()),
            env: None,
        })
    }

    fn detail(&self, ctx: &Ctx) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if let Some(args) = &self.args {
            lines.push(prompt_line("args", args, ctx));
            lines.push(Line::styled(
                "   appended to `mise run <task>` · enter run · esc cancel",
                dim(),
            ));
        }
        let Some(t) = self.current() else {
            return lines;
        };
        let mut title = vec![Span::styled(format!(" {}", t.name), bold())];
        if let Some(src) = &t.source {
            title.push(Span::styled(format!("  {}", tilde(src)), dim()));
        }
        lines.push(Line::from(title));
        if !t.description().is_empty() {
            lines.push(Line::from(format!(" {}", t.description())));
        }
        let body: Vec<String> = match (t.run_lines(), &t.file) {
            (run, _) if !run.is_empty() => run,
            (_, Some(file)) => vec![format!("file {}", tilde(file))],
            _ => vec![],
        };
        for (i, l) in body.iter().filter(|l| !l.trim().is_empty()).enumerate() {
            let prefix = if i == 0 { " $ " } else { "   " };
            lines.push(Line::styled(format!("{prefix}{l}"), dim()));
        }
        if let Some(usage) = t.usage.as_deref().filter(|u| !u.trim().is_empty()) {
            for l in usage
                .lines()
                .filter(|l| l.trim_start().starts_with(['a', 'f']))
            {
                lines.push(Line::styled(
                    format!("   {}", l.trim()),
                    Style::default().fg(Color::Yellow),
                ));
            }
        }
        lines
    }
}

impl PaneApp for TasksPane {
    fn draw(&mut self, f: &mut Frame, ctx: &Ctx) {
        let area = f.area();
        let detail_h = (area.height * 2 / 5).clamp(4, 14);
        let [prompt, list, sep, detail, help] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(detail_h),
            Constraint::Length(1),
        ])
        .areas(area);

        f.render_widget(
            Paragraph::new(prompt_line("mise", &self.query, ctx)),
            prompt,
        );
        let count = format!(
            "{}/{}  {} ",
            self.matches.len(),
            self.tasks.len(),
            tilde(&ctx.dir)
        );
        f.render_widget(
            Paragraph::new(Line::styled(count, dim())).alignment(Alignment::Right),
            prompt,
        );

        if let Some(err) = &self.error {
            f.render_widget(
                Paragraph::new(Line::styled(
                    format!(" {err}"),
                    Style::default().fg(Color::Red),
                )),
                list,
            );
        } else if self.tasks.is_empty() {
            f.render_widget(
                Paragraph::new(Line::styled(" no mise tasks here", dim())),
                list,
            );
        }

        scroll(&mut self.offset, self.selected, list.height as usize);
        let name_w = self
            .tasks
            .iter()
            .map(|t| t.name.chars().count())
            .max()
            .unwrap_or(0)
            .min(28);
        let rows: Vec<Line> = self
            .matches
            .iter()
            .enumerate()
            .skip(self.offset)
            .take(list.height as usize)
            .map(|(i, m)| {
                let t = &self.tasks[m.task];
                let sel = i == self.selected;
                let mut spans = vec![if sel {
                    Span::styled(" ▌ ", Style::default().fg(ACCENT))
                } else {
                    Span::raw("   ")
                }];
                let base = if sel { bold() } else { Style::default() };
                for (ci, ch) in t.name.chars().enumerate() {
                    let style = if m.hits.contains(&(ci as u32)) {
                        base.fg(ACCENT)
                    } else {
                        base
                    };
                    spans.push(Span::styled(ch.to_string(), style));
                }
                let pad = name_w.saturating_sub(t.name.chars().count()) + 2;
                spans.push(Span::raw(" ".repeat(pad)));
                spans.push(Span::styled(t.description().to_string(), dim()));
                Line::from(spans)
            })
            .collect();
        f.render_widget(Paragraph::new(rows), list);

        f.render_widget(
            Paragraph::new(Line::styled("─".repeat(sep.width as usize), dim())),
            sep,
        );
        f.render_widget(Paragraph::new(self.detail(ctx)), detail);
        f.render_widget(
            Paragraph::new(help_line(&[
                ("enter", "run"),
                ("ctrl-o", "run minimized"),
                ("ctrl-e", "args"),
                ("tab", "tasks"),
                ("esc", "close"),
            ])),
            help,
        );
    }

    fn key(&mut self, k: KeyEvent, ctx: &Ctx) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let editing_query = self.args.is_none();
        match k.code {
            KeyCode::Esc if self.args.is_some() => self.args = None,
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                self.refilter();
            }
            KeyCode::Esc => ctx.quit(),
            KeyCode::Char('c') if ctrl => ctx.quit(),
            KeyCode::Tab | KeyCode::BackTab => ctx.focus_sibling(),
            KeyCode::Enter => {
                let minimized = k.modifiers.contains(KeyModifiers::ALT);
                if let Err(e) = self.launch(ctx, minimized) {
                    self.error = Some(format!("{e:#}"));
                }
            }
            KeyCode::Char('o') if ctrl => {
                if let Err(e) = self.launch(ctx, true) {
                    self.error = Some(format!("{e:#}"));
                }
            }
            KeyCode::Char('e') if ctrl => {
                if self.current().is_some() {
                    self.args = Some(self.args.take().unwrap_or_default());
                }
            }
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Char('p' | 'k') if ctrl => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => {
                self.selected = (self.selected + 1).min(self.matches.len().saturating_sub(1))
            }
            KeyCode::Char('n' | 'j') if ctrl => {
                self.selected = (self.selected + 1).min(self.matches.len().saturating_sub(1))
            }
            KeyCode::Backspace => {
                self.input().pop();
                if editing_query {
                    self.refilter();
                }
            }
            KeyCode::Char('u') if ctrl => {
                self.input().clear();
                if editing_query {
                    self.refilter();
                }
            }
            KeyCode::Char(c) if !ctrl => {
                self.input().push(c);
                if editing_query {
                    self.refilter();
                }
            }
            _ => {}
        }
    }
}

// ------------------------------------------------------------ running tasks

struct Row {
    task: Task,
    status: &'static str,
    code: Option<i32>,
    window: &'static str,
    /// How long it ran, or has been running so far.
    took: String,
    last: String,
}

#[derive(Default)]
struct RunningPane {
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

fn took(task: &Task, status: &str) -> String {
    match task.exit() {
        Some(e) => duration(e.finished_at.saturating_sub(e.started_at)),
        None if status == "running" => duration(now_ms().saturating_sub(task.created_at)),
        None => String::new(),
    }
}

impl RunningPane {
    fn current(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    fn rerun(&self, ctx: &Ctx) -> Result<()> {
        let Some(row) = self.current() else {
            return Ok(());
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
        })
    }

    fn act(&mut self, ctx: &Ctx, what: Act) -> Result<()> {
        let Some(row) = self.current() else {
            return Ok(());
        };
        let t = &row.task;
        match what {
            Act::Show if row.window == "closed" => self.rerun(ctx)?,
            Act::Show => {
                if let Some(layer) = &t.layer_id {
                    ctx.rex.set_layer_state(layer, false, true)?;
                }
                ctx.quit();
            }
            Act::Close => {
                if let Some(layer) = t.layer_id.as_deref().filter(|_| row.window != "closed") {
                    ctx.rex.close_layer(layer)?;
                }
            }
            Act::Stop => {
                if let Some(block) = t.block_id.as_deref().filter(|_| row.status == "running") {
                    ctx.rex
                        .terminal(block, "write", json!({ "data": "\u{3}" }))?;
                }
            }
            Act::CloseFinished => {
                for row in self
                    .rows
                    .iter()
                    .filter(|r| r.task.exit().is_some() && r.window != "closed")
                {
                    if let Some(layer) = &row.task.layer_id {
                        let _ = ctx.rex.close_layer(layer);
                    }
                }
            }
        }
        self.tick(ctx);
        Ok(())
    }
}

enum Act {
    Show,
    Close,
    Stop,
    CloseFinished,
}

impl PaneApp for RunningPane {
    fn tick_every(&self) -> Duration {
        Duration::from_secs(1)
    }

    fn tick(&mut self, ctx: &Ctx) {
        let view = ctx.rex.view().ok();
        let keep = self.current().map(|r| r.task.id.clone());
        self.rows = state::list()
            .into_iter()
            .filter(|t| t.session_id == ctx.rex.session)
            .take(40)
            .map(|task| {
                let (status, code, window) = crate::status(&task, view.as_ref());
                Row {
                    took: took(&task, status),
                    last: last_line(&task),
                    task,
                    status,
                    code,
                    window,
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
        let running = self.rows.iter().filter(|r| r.status == "running").count();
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
        let failed = |r: &Row| r.code.filter(|&c| c != 0);
        let code_w = self
            .rows
            .iter()
            .filter_map(|r| failed(r).map(|c| c.to_string().len() + 1))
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
                let (icon, color) = match r.status {
                    "running" => (ctx.spinner(), Color::Yellow),
                    "ok" => (PASSED, Color::Green),
                    "failed" => (FAILED, Color::Red),
                    _ => ("?", Color::DarkGray),
                };
                let closed = r.window == "closed";
                let name_style = match (sel, closed) {
                    (true, _) => bold(),
                    (false, true) => dim(),
                    _ => Style::default(),
                };
                let code = failed(r).map(|c| format!(" {c}")).unwrap_or_default();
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

    fn key(&mut self, k: KeyEvent, ctx: &Ctx) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let res = match k.code {
            KeyCode::Esc | KeyCode::Char('q') => ctx.quit(),
            KeyCode::Char('c') if ctrl => ctx.quit(),
            KeyCode::Tab | KeyCode::BackTab => {
                ctx.focus_sibling();
                Ok(())
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                Ok(())
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(self.rows.len().saturating_sub(1));
                Ok(())
            }
            KeyCode::Enter => self.act(ctx, Act::Show),
            KeyCode::Char('r') => self.rerun(ctx),
            KeyCode::Char('x') => self.act(ctx, Act::Close),
            KeyCode::Char('s') => self.act(ctx, Act::Stop),
            KeyCode::Char('X') => self.act(ctx, Act::CloseFinished),
            _ => Ok(()),
        };
        self.message = res.err().map(|e| format!("{e:#}"));
    }
}

#[cfg(test)]
mod tests {
    use super::{clip, duration, parse_tasks, tidy};

    #[test]
    fn parses_monorepo_task_steps() {
        let json = br#"[
            {"name": "//:check", "run": [{"tasks": ["//backend:check", "//frontend:check"]}, "dprint check"]},
            {"name": "//frontend:test", "run": [{"task": "test:unit"}, {"task": "test:e2e"}]},
            {"name": "hidden", "run": ["x"], "hide": true},
            {"name": 42}
        ]"#;
        let tasks = parse_tasks(json).unwrap();
        let names: Vec<_> = tasks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["//:check", "//frontend:test"]);
        assert_eq!(
            tasks[0].run_lines(),
            [
                "mise run //backend:check ::: //frontend:check",
                "dprint check"
            ]
        );
        assert_eq!(
            tasks[1].run_lines(),
            ["mise run test:unit", "mise run test:e2e"]
        );
    }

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
