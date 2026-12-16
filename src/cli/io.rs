use anyhow::Result;
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::{Hinter, HistoryHinter};
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::{Context as ReadlineContext, Editor, Helper};
use std::borrow::Cow;
use std::cell::RefCell;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;

#[derive(Default)]
struct PersuadorCompleter {
    root: PathBuf,
    suggestions: RefCell<Vec<String>>,
}

impl PersuadorCompleter {
    /// Returns the rest of the first suggestion that extends `line`.
    fn suggestion_hint(&self, line: &str) -> Option<String> {
        self.suggestions
            .borrow()
            .iter()
            .find(|suggestion| suggestion.starts_with(line) && suggestion.len() > line.len())
            .map(|suggestion| suggestion[line.len()..].to_string())
    }
}

impl Completer for PersuadorCompleter {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _: &ReadlineContext<'_>,
    ) -> rustyline::Result<(usize, Vec<Self::Candidate>)> {
        let line = &line[..pos];
        let start = line.rfind(char::is_whitespace).map_or(0, |index| index + 1);
        let prefix = &line[start..];
        let candidates = if line.starts_with('/') && !line.contains(char::is_whitespace) {
            [
                "/add",
                "/drop",
                "/ls",
                "/read-only",
                "/clear",
                "/reset",
                "/tokens",
                "/undo",
                "/diff",
                "/commit",
                "/run",
                "/test",
                "/git",
                "/ask",
                "/code",
                "/architect",
                "/chat-mode",
                "/model",
                "/map",
                "/map-refresh",
                "/mcp",
                "/brave",
                "/help",
                "/exit",
            ]
            .into_iter()
            .filter(|command| command.starts_with(prefix))
            .map(|command| Pair {
                display: command.to_string(),
                replacement: command.to_string(),
            })
            .collect()
        } else {
            crate::cli::commands::expand_paths(&self.root, &format!("{prefix}*"))
                .into_iter()
                .filter_map(|path| {
                    let relative = path.strip_prefix(&self.root).unwrap_or(&path);
                    let replacement = relative.to_string_lossy().replace('\\', "/");
                    replacement.starts_with(prefix).then(|| Pair {
                        display: replacement.clone(),
                        replacement,
                    })
                })
                .collect()
        };
        Ok((start, candidates))
    }
}

impl Hinter for PersuadorCompleter {
    type Hint = String;

    fn hint(&self, line: &str, pos: usize, ctx: &ReadlineContext<'_>) -> Option<String> {
        if pos < line.len() {
            return None;
        }
        self.suggestion_hint(line)
            .or_else(|| HistoryHinter::new().hint(line, pos, ctx))
    }
}

impl Highlighter for PersuadorCompleter {
    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(format!("\x1b[90m{hint}\x1b[0m"))
    }
}
impl Validator for PersuadorCompleter {}
impl Helper for PersuadorCompleter {}

pub struct InputOutput {
    editor: Editor<PersuadorCompleter, DefaultHistory>,
    pub yes_always: bool,
    input_history_file: Option<PathBuf>,
    chat_history_file: PathBuf,
    pretty: bool,
}

impl InputOutput {
    pub fn new(
        root: PathBuf,
        yes_always: bool,
        pretty: bool,
        input_history: Option<PathBuf>,
        chat_history: Option<PathBuf>,
    ) -> Result<Self> {
        let mut editor = Editor::<PersuadorCompleter, DefaultHistory>::new()?;
        editor.set_helper(Some(PersuadorCompleter {
            root,
            suggestions: RefCell::default(),
        }));
        let input_history_file =
            input_history.or_else(|| user_home().map(|home| home.join(".persuader.input.history")));
        if let Some(path) = &input_history_file {
            let _ = editor.load_history(path);
        }
        Ok(Self {
            editor,
            yes_always,
            input_history_file,
            chat_history_file: chat_history
                .unwrap_or_else(|| PathBuf::from(".persuader.chat.history.md")),
            pretty,
        })
    }

    pub fn user_input(&mut self, prompt: &str) -> Result<Option<String>> {
        match self.editor.readline(prompt) {
            Ok(line) => {
                if !line.trim().is_empty() {
                    let _ = self.editor.add_history_entry(line.as_str());
                }
                Ok(Some(line))
            }
            Err(ReadlineError::Interrupted | ReadlineError::Eof) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Reads a line while `suggestion` is shown as a dimmed hint after the
    /// cursor; the right arrow key accepts it, Enter on an empty line skips it.
    pub fn suggest_input(&mut self, prompt: &str, suggestion: &str) -> Result<Option<String>> {
        self.set_suggestions(vec![suggestion.to_string()]);
        let result = self.user_input(prompt);
        self.set_suggestions(Vec::new());
        result
    }

    fn set_suggestions(&mut self, suggestions: Vec<String>) {
        if let Some(helper) = self.editor.helper() {
            *helper.suggestions.borrow_mut() = suggestions;
        }
    }

    pub fn tool_output(&self, text: &str) {
        output("32", text, self.pretty);
    }
    pub fn tool_warning(&self, text: &str) {
        output("33", text, self.pretty);
    }
    pub fn tool_error(&self, text: &str) {
        output("31", text, self.pretty);
    }

    pub fn confirm_ask(&self, question: &str) -> Result<bool> {
        if self.yes_always {
            return Ok(true);
        }
        self.confirm_ask_explicit(question)
    }

    pub fn confirm_ask_explicit(&self, question: &str) -> Result<bool> {
        print!("{question} [y/N] ");
        std::io::stdout().flush()?;
        let mut response = String::new();
        std::io::stdin().read_line(&mut response)?;
        Ok(matches!(
            response.trim().to_ascii_lowercase().as_str(),
            "y" | "yes"
        ))
    }

    pub fn log_chat(&self, role: &str, content: &str) -> Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.chat_history_file)?;
        writeln!(file, "\n### {role}\n\n{content}")?;
        Ok(())
    }

    pub fn save_history(&mut self) {
        if let Some(path) = &self.input_history_file {
            let _ = self.editor.save_history(path);
        }
    }
}

/// Prints a status line, colored when `pretty` is on.
pub fn output(color: &str, text: &str, pretty: bool) {
    if pretty {
        println!("\x1b[{color}m{text}\x1b[0m");
    } else {
        println!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustyline::history::{DefaultHistory, History};

    #[test]
    fn hints_complete_suggestions_and_history_entries() {
        let helper = PersuadorCompleter::default();
        *helper.suggestions.borrow_mut() = vec!["cargo test".to_string()];
        let mut history = DefaultHistory::new();
        history.add("git status").unwrap();
        let ctx = ReadlineContext::new(&history);

        assert_eq!(helper.hint("", 0, &ctx).as_deref(), Some("cargo test"));
        assert_eq!(helper.hint("cargo ", 6, &ctx).as_deref(), Some("test"));
        assert_eq!(helper.hint("cargo test", 10, &ctx), None);
        assert_eq!(helper.hint("git", 3, &ctx).as_deref(), Some(" status"));
        assert_eq!(helper.hint("cargo", 2, &ctx), None);
        assert!(helper.highlight_hint("test").starts_with("\x1b[90m"));
    }
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}
