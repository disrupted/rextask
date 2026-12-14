use super::form::{self, Form, Outcome, Spec};
use super::{ACCENT, Ctx, Flow, PaneApp, bold, dim, help_line, prompt_line, scroll, tilde};
use crate::run::{self, RunOpts};
use anyhow::Result;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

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

    /// `usage` is the unrendered spec, so it only tells whether there is one.
    fn has_params(&self) -> bool {
        self.usage.as_deref().is_some_and(|u| !u.trim().is_empty())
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

enum SpecState {
    Loading,
    Ready(Spec),
    Failed(String),
}

pub(super) struct TasksPane {
    tasks: Vec<MiseTask>,
    error: Option<String>,
    query: String,
    matches: Vec<Match>,
    selected: usize,
    offset: usize,
    /// Some while filling in the parameters of a task.
    form: Option<Form>,
    specs: HashMap<String, SpecState>,
    spec_tx: Sender<(String, Result<Spec>)>,
    spec_rx: Receiver<(String, Result<Spec>)>,
    matcher: Matcher,
}

impl TasksPane {
    pub(super) fn load(dir: &Path) -> Self {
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
        let (spec_tx, spec_rx) = mpsc::channel();
        let mut pane = Self {
            tasks,
            error,
            query: String::new(),
            matches: vec![],
            selected: 0,
            offset: 0,
            form: None,
            specs: HashMap::new(),
            spec_tx,
            spec_rx,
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

    fn current(&self) -> Option<&MiseTask> {
        self.matches.get(self.selected).map(|m| &self.tasks[m.task])
    }

    /// Load the usage spec of the selected task in the background.
    fn prefetch(&mut self, dir: &Path) {
        let Some(task) = self.current().filter(|t| t.has_params()) else {
            return;
        };
        if self.specs.contains_key(&task.name) {
            return;
        }
        let (name, dir, tx) = (task.name.clone(), dir.to_owned(), self.spec_tx.clone());
        self.specs.insert(name.clone(), SpecState::Loading);
        std::thread::spawn(move || {
            let spec = form::fetch(&name, &dir);
            let _ = tx.send((name, spec));
        });
    }

    fn spec(&mut self, task: &str, dir: &Path) -> Result<Spec> {
        if let Some(SpecState::Ready(spec)) = self.specs.get(task) {
            return Ok(spec.clone());
        }
        let spec = form::fetch(task, dir)?;
        self.specs
            .insert(task.into(), SpecState::Ready(spec.clone()));
        Ok(spec)
    }

    /// Run the selected task, or open its form first when it takes parameters.
    fn open(&mut self, ctx: &Ctx, minimized: bool, always_form: bool) -> Result<Flow> {
        let Some(task) = self.current() else {
            return Ok(Flow::Continue);
        };
        let name = task.name.clone();
        let spec = if task.has_params() {
            // without a spec the form still takes free-form arguments
            self.spec(&name, &ctx.dir).unwrap_or_else(|e| {
                self.error = Some(format!("{e:#}"));
                Spec::default()
            })
        } else if always_form {
            Spec::default()
        } else {
            return launch(ctx, &name, Vec::new(), minimized);
        };
        self.form = Some(Form::new(&name, &spec));
        Ok(Flow::Continue)
    }

    fn try_open(&mut self, ctx: &Ctx, minimized: bool, always_form: bool) -> Flow {
        self.open(ctx, minimized, always_form).unwrap_or_else(|e| {
            self.error = Some(format!("{e:#}"));
            Flow::Continue
        })
    }

    fn form_key(&mut self, k: KeyEvent, ctx: &Ctx) -> Flow {
        let Some(form) = self.form.as_mut() else {
            return Flow::Continue;
        };
        match form.key(k) {
            Outcome::Edit => Flow::Continue,
            Outcome::Cancel => {
                self.form = None;
                Flow::Continue
            }
            Outcome::Run { minimized } => {
                let run = form
                    .argv()
                    .and_then(|argv| launch(ctx, &form.task, argv, minimized));
                run.unwrap_or_else(|e| {
                    self.error = Some(format!("{e:#}"));
                    Flow::Continue
                })
            }
        }
    }

    fn detail(&self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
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
        let usage = match self.specs.get(&t.name) {
            Some(SpecState::Ready(spec)) => spec.usage.clone(),
            Some(SpecState::Failed(e)) => e.clone(),
            Some(SpecState::Loading) => "…".into(),
            None => String::new(),
        };
        if !usage.is_empty() {
            lines.push(Line::styled(
                format!("   {usage}"),
                Style::default().fg(Color::Yellow),
            ));
        }
        lines
    }
}

fn launch(ctx: &Ctx, task: &str, args: Vec<String>, minimized: bool) -> Result<Flow> {
    let name = form::shell_words(task, &args);
    let mut cmd = vec!["mise".to_string(), "run".into(), task.into()];
    cmd.extend(args);
    ctx.launch(RunOpts {
        cmd,
        name: Some(format!("mise {name}")),
        key: None,
        replace: true,
        cwd: Some(ctx.dir.clone()),
        bounds: run::DEFAULT_BOUNDS,
        minimized,
        focus: !minimized,
        id: None,
        origin: Some("picker".into()),
        env: None,
    })?;
    Ok(Flow::Quit)
}

impl PaneApp for TasksPane {
    fn tick(&mut self, _ctx: &Ctx) {
        while let Ok((name, spec)) = self.spec_rx.try_recv() {
            let state = match spec {
                Ok(spec) => SpecState::Ready(spec),
                Err(e) => SpecState::Failed(format!("{e:#}")),
            };
            self.specs.insert(name, state);
        }
    }

    fn tick_every(&self) -> Option<Duration> {
        let loading = self.specs.values().any(|s| matches!(s, SpecState::Loading));
        loading.then_some(Duration::from_millis(30))
    }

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

        let prompt_text = match &self.form {
            Some(form) => Line::from(vec![
                Span::styled(" mise › ", dim()),
                Span::styled(form.task.clone(), bold()),
            ]),
            None => prompt_line("mise", &self.query, ctx),
        };
        f.render_widget(Paragraph::new(prompt_text), prompt);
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

        self.prefetch(&ctx.dir);
        if let Some(form) = &self.form {
            f.render_widget(Paragraph::new(form.lines(ctx.focused)), list);
            f.render_widget(
                Paragraph::new(Line::styled("─".repeat(sep.width as usize), dim())),
                sep,
            );
            f.render_widget(Paragraph::new(self.detail()), detail);
            f.render_widget(
                Paragraph::new(help_line(&[
                    ("enter", "run"),
                    ("ctrl-o", "run minimized"),
                    ("←/→", "change"),
                    ("↑/↓", "field"),
                    ("esc", "back"),
                ])),
                help,
            );
            return;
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
        f.render_widget(Paragraph::new(self.detail()), detail);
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

    fn key(&mut self, k: KeyEvent, ctx: &Ctx) -> Flow {
        if self.form.is_some() {
            return self.form_key(k, ctx);
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let last = self.matches.len().saturating_sub(1);
        match k.code {
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                self.refilter();
            }
            KeyCode::Esc => return Flow::Quit,
            KeyCode::Char('c') if ctrl => return Flow::Quit,
            KeyCode::Tab | KeyCode::BackTab => ctx.focus_sibling(),
            KeyCode::Enter => {
                return self.try_open(ctx, k.modifiers.contains(KeyModifiers::ALT), false);
            }
            KeyCode::Char('o') if ctrl => return self.try_open(ctx, true, false),
            KeyCode::Char('e') if ctrl => return self.try_open(ctx, false, true),
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Char('p' | 'k') if ctrl => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(last),
            KeyCode::Char('n' | 'j') if ctrl => self.selected = (self.selected + 1).min(last),
            KeyCode::Backspace => {
                self.query.pop();
                self.refilter();
            }
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.refilter();
            }
            KeyCode::Char(c) if !ctrl => {
                self.query.push(c);
                self.refilter();
            }
            _ => {}
        }
        Flow::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::parse_tasks;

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
}
