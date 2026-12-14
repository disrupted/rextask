//! The parameter form of a mise task, built from its usage spec
//! (`mise tasks info <task> --json`).

use super::{ACCENT, bold, dim};
use anyhow::{Context, Result, bail};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Spec {
    #[serde(default)]
    pub usage: String,
    #[serde(default)]
    flags: Vec<SpecFlag>,
    #[serde(default)]
    args: Vec<SpecArg>,
}

#[derive(Debug, Clone, Deserialize)]
struct SpecFlag {
    name: String,
    #[serde(default)]
    short: Vec<String>,
    #[serde(default)]
    long: Vec<String>,
    #[serde(default)]
    help: Option<String>,
    #[serde(default)]
    hide: bool,
    #[serde(default)]
    arg: Option<SpecFlagArg>,
    #[serde(default)]
    default: Option<Vec<String>>,
    #[serde(default)]
    negate: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct SpecFlagArg {
    #[serde(default)]
    choices: Option<Choices>,
}

#[derive(Debug, Clone, Deserialize)]
struct SpecArg {
    name: String,
    #[serde(default)]
    help: Option<String>,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    var: bool,
    #[serde(default)]
    hide: bool,
    #[serde(default)]
    default: Option<Vec<String>>,
    #[serde(default)]
    choices: Option<Choices>,
}

#[derive(Debug, Clone, Deserialize)]
struct Choices {
    choices: Vec<String>,
}

pub fn fetch(task: &str, dir: &Path) -> Result<Spec> {
    let out = std::process::Command::new("mise")
        .args(["tasks", "info", task, "--json"])
        .current_dir(dir)
        .output()
        .context("running mise")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    parse(&out.stdout)
}

fn parse(json: &[u8]) -> Result<Spec> {
    #[derive(Deserialize)]
    struct Info {
        usage_spec: UsageSpec,
    }
    #[derive(Deserialize)]
    struct UsageSpec {
        cmd: Spec,
    }
    let info: Info = serde_json::from_slice(json).context("parsing `mise tasks info`")?;
    Ok(info.usage_spec.cmd)
}

#[derive(Debug)]
enum Kind {
    /// `None` leaves the flag out.
    Choice {
        choices: Vec<String>,
        index: Option<usize>,
        optional: bool,
    },
    Toggle {
        on: bool,
        default: bool,
        negate: Option<String>,
    },
    Text(String),
}

#[derive(Debug)]
enum Target {
    Flag(String),
    Arg {
        var: bool,
        required: bool,
    },
    /// Free-form arguments appended at the end.
    Rest,
}

#[derive(Debug)]
struct Field {
    label: String,
    help: String,
    kind: Kind,
    target: Target,
}

#[derive(Debug)]
pub struct Form {
    pub task: String,
    fields: Vec<Field>,
    selected: usize,
}

/// What a key did to the form.
pub enum Outcome {
    Edit,
    Cancel,
    Run { minimized: bool },
}

impl Form {
    pub fn new(task: &str, spec: &Spec) -> Self {
        let mut fields: Vec<Field> = spec
            .flags
            .iter()
            .filter(|f| !f.hide)
            .map(flag_field)
            .collect();
        fields.extend(spec.args.iter().filter(|a| !a.hide).map(arg_field));
        fields.push(Field {
            label: "more".into(),
            help: "extra arguments".into(),
            kind: Kind::Text(String::new()),
            target: Target::Rest,
        });
        Self {
            task: task.into(),
            fields,
            selected: 0,
        }
    }

    /// The arguments after `mise run <task>`.
    pub fn argv(&self) -> Result<Vec<String>> {
        let (mut flags, mut args, mut rest) = (Vec::new(), Vec::new(), Vec::new());
        for field in &self.fields {
            match (&field.target, &field.kind) {
                (
                    Target::Flag(flag),
                    Kind::Choice {
                        choices,
                        index: Some(i),
                        ..
                    },
                ) => flags.extend([flag.clone(), choices[*i].clone()]),
                (
                    Target::Flag(flag),
                    Kind::Toggle {
                        on,
                        default,
                        negate,
                    },
                ) => match (on, default, negate) {
                    (true, false, _) => flags.push(flag.clone()),
                    (false, true, Some(negate)) => flags.push(negate.clone()),
                    _ => {}
                },
                (Target::Flag(flag), Kind::Text(value)) => {
                    if !value.is_empty() {
                        flags.extend([flag.clone(), value.clone()]);
                    }
                }
                (Target::Arg { required, .. }, Kind::Choice { choices, index, .. }) => {
                    match index {
                        Some(i) => args.push(choices[*i].clone()),
                        None if *required => bail!("{} is required", field.label),
                        None => {}
                    }
                }
                (Target::Arg { var, required }, Kind::Text(value)) => {
                    let words = if *var {
                        split_words(value)?
                    } else if value.is_empty() {
                        vec![]
                    } else {
                        vec![value.clone()]
                    };
                    if words.is_empty() && *required {
                        bail!("{} is required", field.label);
                    }
                    args.extend(words);
                }
                (Target::Rest, Kind::Text(value)) => rest = split_words(value)?,
                _ => {}
            }
        }
        flags.append(&mut args);
        flags.append(&mut rest);
        Ok(flags)
    }

    pub fn key(&mut self, k: KeyEvent) -> Outcome {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let last = self.fields.len().saturating_sub(1);
        match k.code {
            KeyCode::Esc => return Outcome::Cancel,
            KeyCode::Char('c') if ctrl => return Outcome::Cancel,
            KeyCode::Enter => {
                return Outcome::Run {
                    minimized: k.modifiers.contains(KeyModifiers::ALT),
                };
            }
            KeyCode::Char('o') if ctrl => return Outcome::Run { minimized: true },
            KeyCode::Up | KeyCode::BackTab => self.selected = self.selected.saturating_sub(1),
            KeyCode::Char('p' | 'k') if ctrl => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => self.selected = (self.selected + 1).min(last),
            KeyCode::Char('n' | 'j') if ctrl => self.selected = (self.selected + 1).min(last),
            KeyCode::Left => self.change(-1),
            KeyCode::Right => self.change(1),
            code => self.edit(code, ctrl),
        }
        Outcome::Edit
    }

    fn change(&mut self, by: isize) {
        let Some(field) = self.fields.get_mut(self.selected) else {
            return;
        };
        match &mut field.kind {
            Kind::Choice {
                choices,
                index,
                optional,
            } => {
                // an optional choice cycles through "unset" too
                let slots = choices.len() + usize::from(*optional);
                let pos = match index {
                    Some(i) => *i + usize::from(*optional),
                    None => 0,
                };
                let next = (pos as isize + by).rem_euclid(slots as isize) as usize;
                *index = match (*optional, next) {
                    (true, 0) => None,
                    (true, n) => Some(n - 1),
                    (false, n) => Some(n),
                };
            }
            Kind::Toggle { on, .. } => *on = !*on,
            Kind::Text(_) => {}
        }
    }

    fn edit(&mut self, code: KeyCode, ctrl: bool) {
        let Some(field) = self.fields.get_mut(self.selected) else {
            return;
        };
        match (&mut field.kind, code) {
            (Kind::Toggle { on, .. }, KeyCode::Char(' ')) => *on = !*on,
            (Kind::Text(value), KeyCode::Backspace) => {
                value.pop();
            }
            (Kind::Text(value), KeyCode::Char('u')) if ctrl => value.clear(),
            (Kind::Text(value), KeyCode::Char(c)) if !ctrl => value.push(c),
            _ => {}
        }
    }

    pub fn lines(&self, focused: bool) -> Vec<Line<'static>> {
        let label_w = self
            .fields
            .iter()
            .map(|f| f.label.chars().count())
            .max()
            .unwrap_or(0);
        let mut lines = Vec::new();
        for (i, field) in self.fields.iter().enumerate() {
            let sel = i == self.selected;
            let mut spans = vec![
                if sel {
                    Span::styled(" ▌ ", Style::default().fg(ACCENT))
                } else {
                    Span::raw("   ")
                },
                Span::styled(
                    format!("{:<label_w$}  ", field.label),
                    if sel { bold() } else { Style::default() },
                ),
            ];
            match &field.kind {
                Kind::Choice {
                    choices,
                    index,
                    optional,
                } => {
                    if *optional {
                        spans.push(choice_span("–", index.is_none()));
                    }
                    for (ci, choice) in choices.iter().enumerate() {
                        spans.push(choice_span(choice, *index == Some(ci)));
                    }
                }
                Kind::Toggle { on, .. } => spans.push(Span::styled(
                    if *on { "[x] " } else { "[ ] " },
                    if *on {
                        Style::default().fg(ACCENT)
                    } else {
                        dim()
                    },
                )),
                Kind::Text(value) => {
                    spans.push(Span::raw(value.clone()));
                    if sel && focused {
                        spans.push(Span::styled("▏", Style::default().fg(ACCENT)));
                    }
                    spans.push(Span::raw(" "));
                }
            }
            if !field.help.is_empty() {
                spans.push(Span::styled(format!(" {}", field.help), dim()));
            }
            lines.push(Line::from(spans));
        }
        lines.push(Line::raw(""));
        let preview = match self.argv() {
            Ok(argv) => Line::styled(
                format!(" $ mise run {}", shell_words(&self.task, &argv)),
                dim(),
            ),
            Err(e) => Line::styled(format!(" {e:#}"), Style::default().fg(Color::Red)),
        };
        lines.push(preview);
        lines
    }
}

fn choice_span(text: &str, selected: bool) -> Span<'static> {
    if selected {
        Span::styled(format!("‹{text}› "), bold().fg(ACCENT))
    } else {
        Span::styled(format!(" {text}  "), dim())
    }
}

fn flag_field(f: &SpecFlag) -> Field {
    let flag = match (f.long.first(), f.short.first()) {
        (Some(long), _) => format!("--{long}"),
        (None, Some(short)) => format!("-{short}"),
        (None, None) => format!("--{}", f.name),
    };
    let default = f.default.as_deref().and_then(<[String]>::first);
    let kind = match &f.arg {
        Some(arg) => match &arg.choices {
            Some(c) if !c.choices.is_empty() => Kind::Choice {
                index: default.and_then(|d| c.choices.iter().position(|x| x == d)),
                choices: c.choices.clone(),
                optional: true,
            },
            _ => Kind::Text(default.cloned().unwrap_or_default()),
        },
        None => {
            let default = default.is_some_and(|d| d == "true");
            Kind::Toggle {
                on: default,
                default,
                negate: f.negate.clone(),
            }
        }
    };
    Field {
        label: f.name.clone(),
        help: f.help.clone().unwrap_or_default(),
        kind,
        target: Target::Flag(flag),
    }
}

fn arg_field(a: &SpecArg) -> Field {
    let default = a.default.as_deref().and_then(<[String]>::first);
    let kind = match &a.choices {
        Some(c) if !c.choices.is_empty() => Kind::Choice {
            index: default
                .and_then(|d| c.choices.iter().position(|x| x == d))
                .or(a.required.then_some(0)),
            choices: c.choices.clone(),
            optional: !a.required,
        },
        _ => Kind::Text(default.cloned().unwrap_or_default()),
    };
    Field {
        label: a.name.clone(),
        help: a.help.clone().unwrap_or_default(),
        kind,
        target: Target::Arg {
            var: a.var,
            required: a.required,
        },
    }
}

/// Split like a POSIX shell, but only quotes and backslashes are special.
fn split_words(s: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => words.extend(word.take()),
            '\'' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => w.push(c),
                        None => bail!("unclosed ' in {s:?}"),
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => w.extend(chars.next()),
                        Some(c) => w.push(c),
                        None => bail!("unclosed \" in {s:?}"),
                    }
                }
            }
            '\\' => word.get_or_insert_default().extend(chars.next()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Ok(words)
}

pub fn shell_words(task: &str, argv: &[String]) -> String {
    std::iter::once(task)
        .chain(argv.iter().map(String::as_str))
        .map(|w| {
            if !w.is_empty() && !w.contains(|c: char| c.is_whitespace() || "'\"\\$`".contains(c)) {
                w.to_string()
            } else {
                format!("'{}'", w.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: &str = r#"{"usage_spec": {"cmd": {
        "usage": "[-e --env <env>] [-v --volumes]",
        "args": [],
        "flags": [
            {"name": "env", "short": ["e"], "long": ["env"], "help": "Environment",
             "arg": {"name": "env", "required": true, "choices": {"choices": ["dev", "prod"]}},
             "default": ["dev"]},
            {"name": "volumes", "short": ["v"], "long": ["volumes"], "help": "Remove volumes"}
        ]
    }}}"#;

    const UP: &str = r#"{"usage_spec": {"cmd": {
        "args": [{"name": "service", "required": false, "var": true}],
        "flags": [
            {"name": "watch", "long": ["watch"], "default": ["true"], "negate": "--no-watch"},
            {"name": "secret", "long": ["secret"], "hide": true}
        ]
    }}}"#;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn defaults_become_explicit_flags() {
        let spec = parse(DOWN.as_bytes()).unwrap();
        let form = Form::new("down", &spec);
        assert_eq!(form.argv().unwrap(), ["--env", "dev"]);
    }

    #[test]
    fn choices_cycle_through_unset_and_toggles_flip() {
        let mut form = Form::new("down", &parse(DOWN.as_bytes()).unwrap());
        form.key(key(KeyCode::Right));
        assert_eq!(form.argv().unwrap(), ["--env", "prod"]);
        form.key(key(KeyCode::Right));
        assert!(form.argv().unwrap().is_empty());
        form.key(key(KeyCode::Down));
        form.key(key(KeyCode::Char(' ')));
        assert_eq!(form.argv().unwrap(), ["--volumes"]);
    }

    #[test]
    fn negated_defaults_and_variadic_args() {
        let mut form = Form::new("up", &parse(UP.as_bytes()).unwrap());
        assert_eq!(
            form.fields.len(),
            3,
            "hidden flag skipped, extra field added"
        );
        assert!(form.argv().unwrap().is_empty());
        form.key(key(KeyCode::Left));
        form.key(key(KeyCode::Down));
        for c in "api 'worker 2'".chars() {
            form.key(key(KeyCode::Char(c)));
        }
        form.key(key(KeyCode::Down));
        for c in "-- -x".chars() {
            form.key(key(KeyCode::Char(c)));
        }
        assert_eq!(
            form.argv().unwrap(),
            ["--no-watch", "api", "worker 2", "--", "-x"]
        );
    }

    #[test]
    fn splits_words_like_a_shell() {
        assert_eq!(
            split_words(r#" a "b c" d\ e 'f''g' "#).unwrap(),
            ["a", "b c", "d e", "fg"]
        );
        assert_eq!(split_words("''").unwrap(), [""]);
        assert!(split_words("'open").is_err());
    }

    #[test]
    fn previews_quote_what_needs_it() {
        let argv = ["--name".to_string(), "worker 2".into()];
        assert_eq!(shell_words("//:up", &argv), "//:up --name 'worker 2'");
    }
}
