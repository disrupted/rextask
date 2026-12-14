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
use std::path::{Path, PathBuf};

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

pub(super) struct TasksPane {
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

    fn launch(&self, ctx: &Ctx, minimized: bool) -> Result<Flow> {
        let Some(task) = self.current() else {
            return Ok(Flow::Continue);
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
        })?;
        Ok(Flow::Quit)
    }

    fn try_launch(&mut self, ctx: &Ctx, minimized: bool) -> Flow {
        self.launch(ctx, minimized).unwrap_or_else(|e| {
            self.error = Some(format!("{e:#}"));
            Flow::Continue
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

    fn key(&mut self, k: KeyEvent, ctx: &Ctx) -> Flow {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let editing_query = self.args.is_none();
        match k.code {
            KeyCode::Esc if self.args.is_some() => self.args = None,
            KeyCode::Esc if !self.query.is_empty() => {
                self.query.clear();
                self.refilter();
            }
            KeyCode::Esc => return Flow::Quit,
            KeyCode::Char('c') if ctrl => return Flow::Quit,
            KeyCode::Tab | KeyCode::BackTab => ctx.focus_sibling(),
            KeyCode::Enter => return self.try_launch(ctx, k.modifiers.contains(KeyModifiers::ALT)),
            KeyCode::Char('o') if ctrl => return self.try_launch(ctx, true),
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
