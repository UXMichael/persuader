//! The prompts sent to the model.
//!
//! Every prompt is a text file in `src/prompts/` (examples in `src/prompts/examples/`). The files
//! are compiled into the binary as defaults, so persuader works without any prompt files on disk.
//! Users can replace single prompts without rebuilding: a file with the same name in one of the
//! prompt directories (see [`prompt_dirs`]) overrides the built-in text. `persuader --init-prompts`
//! writes the built-in prompts to the user prompt directory as a starting point.
//!
//! Placeholders such as `{fence[0]}`, `{final_reminders}` or `{platform}` are replaced when the
//! prompt is used. They must be kept in custom prompts for the feature they belong to to work.
//!
//! Many of the prompts are taken from aider, partly changed. aider is under the Apache License 2.0, see
//! `THIRD-PARTY-NOTICES.md`.

use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::llm::ChatMessage;

/// Name of the prompt directory in the user config directory and, inside `.persuader/`, in a
/// project.
pub const PROMPTS_DIR: &str = "prompts";
/// Sub directory of a prompt directory that holds the few-shot examples.
pub const EXAMPLES_DIR: &str = "examples";
/// Separates the messages of an examples file. Each message starts with a `[role]` line.
pub const EXAMPLE_SEPARATOR: &str = "\n<<< message >>>\n";

/// The edit format in which the model changes files only by calling `edit_file` and
/// `write_file`; edits written in a reply are not applied.
pub const TOOLS_FORMAT: &str = "tools";

/// One prompt: its file name (relative to a prompt directory, without `.txt`) and built-in text.
#[derive(Debug)]
pub struct Prompt {
    pub name: &'static str,
    default: &'static str,
}

impl Prompt {
    /// The prompt text: the user's override if one was loaded, else the built-in text.
    pub fn text(&self) -> &'static str {
        texts()
            .get(self.name)
            .copied()
            .unwrap_or_else(|| normalize_static(self.default))
    }

    pub fn default_text(&self) -> &'static str {
        self.default
    }

    pub fn file_name(&self) -> String {
        format!("{}.txt", self.name)
    }

    fn is_examples(&self) -> bool {
        self.name.starts_with("examples/")
    }
}

macro_rules! prompts {
    ($($ident:ident => $file:literal,)*) => {
        $(
            pub static $ident: Prompt = Prompt {
                name: $file,
                default: include_str!(concat!("prompts/", $file, ".txt")),
            };
        )*
        /// All prompts, in a stable order.
        pub static ALL: &[&Prompt] = &[$(&$ident),*];
    };
}

prompts! {
    COMMIT_MESSAGE => "COMMIT_MESSAGE",
    SUMMARIZE => "SUMMARIZE",
    SUMMARY_PREFIX => "SUMMARY_PREFIX",
    RUN_OUTPUT => "RUN_OUTPUT",
    LSP_ERRORS => "LSP_ERRORS",
    ADDED_FILES => "ADDED_FILES",
    UNDONE => "UNDONE",
    FILES_CONTENT_PREFIX => "FILES_CONTENT_PREFIX",
    READ_ONLY_FILES_PREFIX => "READ_ONLY_FILES_PREFIX",
    REPO_CONTENT_PREFIX => "REPO_CONTENT_PREFIX",
    FILES_NO_FULL_FILES => "FILES_NO_FULL_FILES",
    FILES_NO_FULL_FILES_WITH_REPO_MAP => "FILES_NO_FULL_FILES_WITH_REPO_MAP",
    FILES_CONTENT_ASSISTANT_REPLY => "FILES_CONTENT_ASSISTANT_REPLY",
    READ_ONLY_ASSISTANT_REPLY => "READ_ONLY_ASSISTANT_REPLY",
    REPO_CONTENT_ASSISTANT_REPLY => "REPO_CONTENT_ASSISTANT_REPLY",
    FILES_NO_FULL_FILES_WITH_REPO_MAP_REPLY => "FILES_NO_FULL_FILES_WITH_REPO_MAP_REPLY",
    ASK_FILES_CONTENT_PREFIX => "ASK_FILES_CONTENT_PREFIX",
    ASK_FILES_CONTENT_REPLY => "ASK_FILES_CONTENT_REPLY",
    ASK_FILES_NO_FULL => "ASK_FILES_NO_FULL",
    ASK_REPO_CONTENT_PREFIX => "ASK_REPO_CONTENT_PREFIX",
    EDITBLOCK_MAIN => "EDITBLOCK_MAIN",
    EDITBLOCK_REMINDER => "EDITBLOCK_REMINDER",
    EDITBLOCK_EXAMPLES => "examples/EDITBLOCK_EXAMPLES",
    WHOLEFILE_MAIN => "WHOLEFILE_MAIN",
    WHOLEFILE_REMINDER => "WHOLEFILE_REMINDER",
    WHOLEFILE_EXAMPLES => "examples/WHOLEFILE_EXAMPLES",
    UDIFF_MAIN => "UDIFF_MAIN",
    UDIFF_REMINDER => "UDIFF_REMINDER",
    UDIFF_EXAMPLES => "examples/UDIFF_EXAMPLES",
    TOOLS_MAIN => "TOOLS_MAIN",
    TOOLS_REPO_CONTENT_PREFIX => "TOOLS_REPO_CONTENT_PREFIX",
    EXAMPLES_SYSTEM_PREFIX => "EXAMPLES_SYSTEM_PREFIX",
    EXAMPLES_END => "EXAMPLES_END",
    EXAMPLES_END_REPLY => "EXAMPLES_END_REPLY",
    ASK_MAIN => "ASK_MAIN",
    ARCHITECT_MAIN => "ARCHITECT_MAIN",
    SHELL_CMD_PROMPT => "SHELL_CMD_PROMPT",
    NO_SHELL_CMD_PROMPT => "NO_SHELL_CMD_PROMPT",
    SHELL_CMD_REMINDER => "SHELL_CMD_REMINDER",
    RENAME_WITH_SHELL => "RENAME_WITH_SHELL",
    GO_AHEAD_TIP => "GO_AHEAD_TIP",
    AGENT_TOOLS => "AGENT_TOOLS",
    EDITS_IN_REPLY => "EDITS_IN_REPLY",
    EDITS_ONLY_WITH_TOOLS => "EDITS_ONLY_WITH_TOOLS",
    OPEN_TODOS => "OPEN_TODOS",
    CONTINUE_STEPS => "CONTINUE_STEPS",
    MEMORY_INDEX => "MEMORY_INDEX",
    SKILLS_INDEX => "SKILLS_INDEX",
    FOLDERS => "FOLDERS",
    RAG_CONTEXT_PREFIX => "RAG_CONTEXT_PREFIX",
    RAG_CONTEXT_REPLY => "RAG_CONTEXT_REPLY",
    CLAUDE_CLI_SYSTEM => "CLAUDE_CLI_SYSTEM",
    CLAUDE_CLI_TOOLS => "CLAUDE_CLI_TOOLS",
    TEAM_LEAD => "TEAM_LEAD",
    TEAM_MEMBER => "TEAM_MEMBER",
    TEAM_REQUEST => "TEAM_REQUEST",
    SUBAGENT => "SUBAGENT",
    BOARD_ITEM => "BOARD_ITEM",
    BOARD_UNFINISHED => "BOARD_UNFINISHED",
    EDITS_APPLIED_BEFORE_TOOLS => "EDITS_APPLIED_BEFORE_TOOLS",
    EDITS_FAILED_BEFORE_TOOLS => "EDITS_FAILED_BEFORE_TOOLS",
}

static TEXTS: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

fn texts() -> &'static HashMap<&'static str, &'static str> {
    TEXTS.get_or_init(HashMap::new)
}

/// Built-in texts with Windows line endings (a checkout with `core.autocrlf`) are normalized once.
fn normalize_static(text: &'static str) -> &'static str {
    if !text.contains('\r') {
        return text;
    }
    static NORMALIZED: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    NORMALIZED.get_or_init(|| {
        ALL.iter()
            .filter(|prompt| prompt.default.contains('\r'))
            .map(|prompt| {
                let text: &'static str = Box::leak(normalize(prompt.default).into_boxed_str());
                (prompt.default, text)
            })
            .collect()
    })[text]
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Prompt overrides read from the prompt directories.
#[derive(Debug, Default)]
pub struct Overrides {
    /// Prompt name to text and the file it came from.
    pub texts: HashMap<&'static str, (String, PathBuf)>,
    pub warnings: Vec<String>,
}

/// The prompt directories, lowest priority first: the user directory next to the user config,
/// `.persuader/prompts` in the Git root and in the current directory, then `--prompts-dir`.
pub fn prompt_dirs(
    user_dir: Option<&Path>,
    cwd: &Path,
    git_root: Option<&Path>,
    explicit: Option<&Path>,
) -> Vec<PathBuf> {
    let project_dir =
        |dir: &Path| persuader_config::project_path(dir, Path::new(".persuader").join(PROMPTS_DIR));
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |dir: PathBuf| {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if let Some(dir) = user_dir {
        push(dir.to_path_buf());
    }
    if let Some(root) = git_root {
        push(project_dir(root));
    }
    push(project_dir(cwd));
    if let Some(dir) = explicit {
        push(dir.to_path_buf());
    }
    dirs
}

/// The user prompt directory: `prompts/` next to the user config file.
pub fn user_prompt_dir() -> Result<PathBuf> {
    let config = crate::cli::config::default_config_path()?;
    let dir = config
        .parent()
        .ok_or_else(|| anyhow!("config path {} has no parent", config.display()))?;
    Ok(dir.join(PROMPTS_DIR))
}

/// Reads the prompt files in `dirs`; later directories win. Missing directories are skipped.
/// Unreadable files, unknown file names and malformed examples are reported as warnings and the
/// built-in text is kept for them.
pub fn read_overrides(dirs: &[PathBuf]) -> Overrides {
    let mut overrides = Overrides::default();
    for dir in dirs {
        for sub in [None, Some(EXAMPLES_DIR)] {
            let dir = match sub {
                Some(sub) => dir.join(sub),
                None => dir.clone(),
            };
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let mut paths = entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.is_file())
                .collect::<Vec<_>>();
            paths.sort();
            for path in paths {
                let Some(stem) = path
                    .extension()
                    .filter(|ext| *ext == "txt")
                    .and(path.file_stem())
                    .and_then(|stem| stem.to_str())
                else {
                    continue;
                };
                let name = match sub {
                    Some(sub) => format!("{sub}/{stem}"),
                    None => stem.to_string(),
                };
                let Some(prompt) = ALL.iter().find(|prompt| prompt.name == name) else {
                    overrides
                        .warnings
                        .push(format!("Ignoring unknown prompt file {}", path.display()));
                    continue;
                };
                let text = match fs::read_to_string(&path) {
                    Ok(text) => normalize(&text),
                    Err(error) => {
                        overrides
                            .warnings
                            .push(format!("Could not read prompt {}: {error}", path.display()));
                        continue;
                    }
                };
                if prompt.is_examples()
                    && let Err(error) = parse_examples(&text)
                {
                    overrides
                        .warnings
                        .push(format!("Ignoring prompt {}: {error:#}", path.display()));
                    continue;
                }
                overrides.texts.insert(prompt.name, (text, path));
            }
        }
    }
    overrides
}

/// Installs the overrides for the rest of the process. Call it once at startup, before any
/// prompt is used; later calls have no effect.
pub fn init(overrides: &Overrides) {
    let texts = overrides
        .texts
        .iter()
        .map(|(name, (text, _))| {
            let text: &'static str = Box::leak(text.clone().into_boxed_str());
            (*name, text)
        })
        .collect();
    let _ = TEXTS.set(texts);
}

/// Writes the built-in prompts to `dir` so they can be edited. Existing files are kept.
/// Returns the number of files written.
pub fn write_defaults(dir: &Path) -> Result<usize> {
    let mut written = 0;
    for prompt in ALL {
        let path = dir.join(prompt.file_name());
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        fs::write(&path, normalize(prompt.default))
            .with_context(|| format!("could not write {}", path.display()))?;
        written += 1;
    }
    Ok(written)
}

/// Parses an examples file: messages separated by [`EXAMPLE_SEPARATOR`], each starting with a
/// `[user]` or `[assistant]` line.
pub fn parse_examples(text: &str) -> Result<Vec<(String, String)>> {
    let text = normalize(text);
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    text.split(EXAMPLE_SEPARATOR)
        .enumerate()
        .map(|(index, part)| {
            let (first, content) = part.split_once('\n').unwrap_or((part, ""));
            let role = first
                .trim()
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
                .ok_or_else(|| {
                    anyhow!(
                        "message {} must start with a `[user]` or `[assistant]` line",
                        index + 1
                    )
                })?;
            if !matches!(role, "user" | "assistant") {
                bail!("message {} has unknown role `{role}`", index + 1);
            }
            Ok((role.to_string(), content.to_string()))
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
pub struct PromptOptions<'a> {
    pub suggest_shell_commands: bool,
    pub lazy: bool,
    pub overeager: bool,
    pub language: &'a str,
    pub file_fence: &'a str,
}

#[derive(Debug, Clone, Copy)]
struct PromptSet {
    main_system: &'static str,
    system_reminder: &'static str,
    examples: Option<&'static Prompt>,
    shell_prompt: bool,
    shell_reminder: bool,
    ask_or_architect: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ContextPrompts {
    pub files_content_prefix: &'static str,
    pub files_content_assistant_reply: &'static str,
    pub files_no_full_files: &'static str,
    pub files_no_full_files_with_repo_map: &'static str,
    pub files_no_full_files_with_repo_map_reply: &'static str,
    pub repo_content_prefix: &'static str,
    pub read_only_files_prefix: &'static str,
}

pub fn context_prompts(format: &str, mode: &str) -> ContextPrompts {
    if matches!(mode, "ask" | "architect") {
        ContextPrompts {
            files_content_prefix: ASK_FILES_CONTENT_PREFIX.text(),
            files_content_assistant_reply: ASK_FILES_CONTENT_REPLY.text(),
            files_no_full_files: ASK_FILES_NO_FULL.text(),
            files_no_full_files_with_repo_map: "",
            files_no_full_files_with_repo_map_reply: "",
            repo_content_prefix: ASK_REPO_CONTENT_PREFIX.text(),
            read_only_files_prefix: READ_ONLY_FILES_PREFIX.text(),
        }
    } else if format == TOOLS_FORMAT {
        // The model reads and changes files that are not in the chat, too.
        ContextPrompts {
            files_content_prefix: FILES_CONTENT_PREFIX.text(),
            files_content_assistant_reply: ASK_FILES_CONTENT_REPLY.text(),
            files_no_full_files: "",
            files_no_full_files_with_repo_map: "",
            files_no_full_files_with_repo_map_reply: "",
            repo_content_prefix: TOOLS_REPO_CONTENT_PREFIX.text(),
            read_only_files_prefix: READ_ONLY_FILES_PREFIX.text(),
        }
    } else {
        ContextPrompts {
            files_content_prefix: FILES_CONTENT_PREFIX.text(),
            files_content_assistant_reply: FILES_CONTENT_ASSISTANT_REPLY.text(),
            files_no_full_files: FILES_NO_FULL_FILES.text(),
            files_no_full_files_with_repo_map: FILES_NO_FULL_FILES_WITH_REPO_MAP.text(),
            files_no_full_files_with_repo_map_reply: FILES_NO_FULL_FILES_WITH_REPO_MAP_REPLY.text(),
            repo_content_prefix: REPO_CONTENT_PREFIX.text(),
            read_only_files_prefix: READ_ONLY_FILES_PREFIX.text(),
        }
    }
}

fn prompt_set(format: &str, mode: &str) -> PromptSet {
    match mode {
        "ask" => PromptSet {
            main_system: ASK_MAIN.text(),
            system_reminder: "{final_reminders}",
            examples: None,
            shell_prompt: false,
            shell_reminder: false,
            ask_or_architect: true,
        },
        "architect" => PromptSet {
            main_system: ARCHITECT_MAIN.text(),
            system_reminder: "",
            examples: None,
            shell_prompt: false,
            shell_reminder: false,
            ask_or_architect: true,
        },
        _ => match format {
            TOOLS_FORMAT => PromptSet {
                main_system: TOOLS_MAIN.text(),
                system_reminder: "",
                examples: None,
                shell_prompt: false,
                shell_reminder: false,
                ask_or_architect: false,
            },
            "whole" | "wholefile" => PromptSet {
                main_system: WHOLEFILE_MAIN.text(),
                system_reminder: WHOLEFILE_REMINDER.text(),
                examples: Some(&WHOLEFILE_EXAMPLES),
                shell_prompt: false,
                shell_reminder: false,
                ask_or_architect: false,
            },
            "udiff" => PromptSet {
                main_system: UDIFF_MAIN.text(),
                system_reminder: UDIFF_REMINDER.text(),
                examples: Some(&UDIFF_EXAMPLES),
                shell_prompt: true,
                shell_reminder: true,
                ask_or_architect: false,
            },
            _ => PromptSet {
                main_system: EDITBLOCK_MAIN.text(),
                system_reminder: EDITBLOCK_REMINDER.text(),
                examples: Some(&EDITBLOCK_EXAMPLES),
                shell_prompt: true,
                shell_reminder: true,
                ask_or_architect: false,
            },
        },
    }
}

/// How to use the agent tools. Only without [`TOOLS_FORMAT`] are edits made in the reply.
pub fn agent_tools(format: &str) -> String {
    let edits = if format == TOOLS_FORMAT {
        String::new()
    } else {
        format!("{}\n", EDITS_IN_REPLY.text().trim_end())
    };
    let text = AGENT_TOOLS.text().trim_end();
    text.replace("{edits_in_reply}\n", &edits)
}

pub fn examples(format: &str, mode: &str, fence: &str) -> Vec<ChatMessage> {
    let Some(prompt) = prompt_set(format, mode).examples else {
        return Vec::new();
    };
    // Overrides are validated when they are loaded, so only a broken built-in file can fail here.
    parse_examples(prompt.text())
        .or_else(|_| parse_examples(prompt.default_text()))
        .unwrap_or_default()
        .into_iter()
        .map(|(role, content)| {
            ChatMessage::new(
                role,
                content
                    .replace("{fence[0]}", fence)
                    .replace("{fence[1]}", fence),
            )
        })
        .collect()
}

pub fn fmt_system(format: &str, mode: &str, options: PromptOptions<'_>) -> String {
    let (main, reminder) = fmt_system_parts(format, mode, options);
    if reminder.is_empty() {
        main
    } else {
        format!("{main}\n\n{reminder}")
    }
}

pub fn fmt_system_parts(format: &str, mode: &str, options: PromptOptions<'_>) -> (String, String) {
    let set = prompt_set(format, mode);
    let shell_cmd_prompt = if set.shell_prompt && options.suggest_shell_commands {
        SHELL_CMD_PROMPT
            .text()
            .replace("{platform}", platform_description())
    } else {
        NO_SHELL_CMD_PROMPT
            .text()
            .replace("{platform}", platform_description())
    };
    let reminders = final_reminders(options, set.ask_or_architect);
    let mut main = set
        .main_system
        .replace("{final_reminders}", &reminders)
        .replace("{shell_cmd_prompt}", &shell_cmd_prompt)
        .replace("{language}", options.language)
        .replace(
            "{overeager_prompt}",
            if options.overeager {
                "Do not return fully detailed code or full diffs.\nDescribe the needed changes or give a plan.\nProviding code snippets or pseudo-code is fine,\nif it helps explain the plan or the needed changes.\n"
            } else {
                ""
            },
        );
    if set.shell_prompt && !set.main_system.contains("{shell_cmd_prompt}") {
        main.push_str("\n\n");
        main.push_str(&shell_cmd_prompt);
    }
    let quad_backtick_reminder = if options.file_fence.contains("```") {
        "If the file content itself contains triple-backtick fences, use a longer outer fence so the code content is not confused with the fence.\n"
    } else {
        ""
    };
    let rename_with_shell = if options.suggest_shell_commands {
        RENAME_WITH_SHELL.text()
    } else {
        ""
    };
    let go_ahead_tip = if options.suggest_shell_commands {
        GO_AHEAD_TIP.text()
    } else {
        ""
    };
    let shell_cmd_reminder = if set.shell_reminder && options.suggest_shell_commands {
        SHELL_CMD_REMINDER.text()
    } else {
        ""
    };
    let reminder = set
        .system_reminder
        .replace("{fence[0]}", options.file_fence)
        .replace("{fence[1]}", options.file_fence)
        .replace("{quad_backtick_reminder}", quad_backtick_reminder)
        .replace("{rename_with_shell}", rename_with_shell)
        .replace("{go_ahead_tip}", go_ahead_tip)
        .replace("{final_reminders}", &reminders)
        .replace("{shell_cmd_reminder}", shell_cmd_reminder);
    (main, reminder)
}

fn final_reminders(options: PromptOptions<'_>, ask_or_architect: bool) -> String {
    let mut reminders = String::new();
    if options.lazy {
        reminders.push_str(
            "You are diligent and tireless!\nYou NEVER leave comments describing code without implementing it!\nYou always COMPLETELY IMPLEMENT the needed code!\n",
        );
    }
    if options.overeager && !ask_or_architect {
        reminders.push_str(
            "Pay careful attention to the scope of the user's request.\nDo what they ask, but no more.\nDo not improve, comment, fix or modify unrelated parts of the code in any way!\n",
        );
    }
    reminders
}

fn platform_description() -> &'static str {
    match std::env::consts::OS {
        "windows" => "Windows (PowerShell or cmd)",
        "macos" => "macOS (zsh)",
        _ => "Linux/Unix (bash or sh)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> PromptOptions<'static> {
        PromptOptions {
            suggest_shell_commands: true,
            lazy: false,
            overeager: false,
            language: "English",
            file_fence: "```",
        }
    }

    #[test]
    fn formats_placeholders_and_preserves_editblock_examples() {
        let system = fmt_system("diff", "code", options());
        for placeholder in [
            "{fence",
            "{final_reminders}",
            "{shell_cmd_prompt}",
            "{platform}",
            "{quad_backtick_reminder}",
            "{rename_with_shell}",
            "{go_ahead_tip}",
        ] {
            assert!(!system.contains(placeholder), "unexpanded {placeholder}");
        }
        let examples = examples("diff", "code", "```");
        assert!(
            examples
                .iter()
                .any(|message| message.content.contains("<<<<<<< SEARCH")
                    && message.content.contains("```python"))
        );
    }

    #[test]
    fn the_tools_format_never_asks_for_edits_in_the_reply() {
        let system = fmt_system(TOOLS_FORMAT, "code", options());
        assert!(system.contains("`edit_file`") && system.contains("`write_file`"));
        assert!(!system.contains('{'), "{system}");
        assert!(examples(TOOLS_FORMAT, "code", "```").is_empty());

        let reply = "Make edits in your reply";
        assert!(!agent_tools(TOOLS_FORMAT).contains(reply));
        assert!(agent_tools("diff").contains(&format!("\n{reply}")));
        for format in [TOOLS_FORMAT, "diff"] {
            assert!(!agent_tools(format).contains("{edits"));
        }

        let context = context_prompts(TOOLS_FORMAT, "code");
        assert!(!context.repo_content_prefix.contains("add them to the chat"));
        assert!(context.files_no_full_files.is_empty());
        let ask = context_prompts("diff", "ask").repo_content_prefix;
        assert_eq!(
            context_prompts(TOOLS_FORMAT, "ask").repo_content_prefix,
            ask
        );
    }

    #[test]
    fn builtin_examples_parse_into_alternating_messages() {
        for prompt in [&EDITBLOCK_EXAMPLES, &WHOLEFILE_EXAMPLES, &UDIFF_EXAMPLES] {
            let messages = parse_examples(prompt.default_text()).unwrap();
            assert!(messages.len() >= 2, "{}", prompt.name);
            for (index, (role, content)) in messages.iter().enumerate() {
                let expected = if index % 2 == 0 { "user" } else { "assistant" };
                assert_eq!(role, expected, "{}", prompt.name);
                assert!(!content.trim().is_empty(), "{}", prompt.name);
            }
        }
        assert_eq!(examples("udiff", "code", "```").len(), 2);
        assert!(examples("diff", "ask", "```").is_empty());
    }

    #[test]
    fn later_prompt_dirs_win_and_bad_files_are_reported() {
        let temp = tempfile::tempdir().unwrap();
        let user = temp.path().join("user");
        let project = temp.path().join("project");
        fs::create_dir_all(user.join(EXAMPLES_DIR)).unwrap();
        fs::create_dir_all(project.join(EXAMPLES_DIR)).unwrap();
        fs::write(user.join("COMMIT_MESSAGE.txt"), "user commit").unwrap();
        fs::write(user.join("ASK_MAIN.txt"), "user ask\r\nsecond line").unwrap();
        fs::write(project.join("COMMIT_MESSAGE.txt"), "project commit").unwrap();
        fs::write(project.join("TYPO.txt"), "unknown").unwrap();
        fs::write(project.join("notes.md"), "not a prompt").unwrap();
        fs::write(
            project.join(EXAMPLES_DIR).join("UDIFF_EXAMPLES.txt"),
            "no role line",
        )
        .unwrap();
        fs::write(
            user.join(EXAMPLES_DIR).join("WHOLEFILE_EXAMPLES.txt"),
            "[user]\nhi\n<<< message >>>\n[assistant]\nhello",
        )
        .unwrap();

        let overrides = read_overrides(&[user, project.clone()]);
        let text = |name: &str| overrides.texts.get(name).map(|(text, _)| text.as_str());
        assert_eq!(text("COMMIT_MESSAGE"), Some("project commit"));
        assert_eq!(text("ASK_MAIN"), Some("user ask\nsecond line"));
        assert_eq!(
            text("examples/WHOLEFILE_EXAMPLES"),
            Some("[user]\nhi\n<<< message >>>\n[assistant]\nhello")
        );
        assert_eq!(text("examples/UDIFF_EXAMPLES"), None);
        assert_eq!(overrides.texts.len(), 3);
        assert_eq!(overrides.warnings.len(), 2, "{:?}", overrides.warnings);
        assert!(overrides.warnings.iter().any(|w| w.contains("TYPO.txt")));
        assert!(
            overrides
                .warnings
                .iter()
                .any(|w| w.contains("UDIFF_EXAMPLES.txt"))
        );
    }

    #[test]
    fn written_defaults_round_trip_and_keep_existing_files() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("prompts");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SUMMARIZE.txt"), "mine").unwrap();

        assert_eq!(write_defaults(&dir).unwrap(), ALL.len() - 1);
        assert_eq!(
            fs::read_to_string(dir.join("SUMMARIZE.txt")).unwrap(),
            "mine"
        );
        assert_eq!(write_defaults(&dir).unwrap(), 0);

        let overrides = read_overrides(std::slice::from_ref(&dir));
        assert!(overrides.warnings.is_empty(), "{:?}", overrides.warnings);
        assert_eq!(overrides.texts.len(), ALL.len());
        for prompt in ALL.iter().filter(|prompt| prompt.name != "SUMMARIZE") {
            assert_eq!(
                overrides.texts[prompt.name].0,
                normalize(prompt.default_text()),
                "{}",
                prompt.name
            );
        }
    }

    #[test]
    fn prompt_dirs_are_ordered_and_deduplicated() {
        let cwd = Path::new("/work/repo");
        let dirs = prompt_dirs(
            Some(Path::new("/config/prompts")),
            cwd,
            Some(cwd),
            Some(Path::new("/custom")),
        );
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/config/prompts"),
                cwd.join(".persuader").join(PROMPTS_DIR),
                PathBuf::from("/custom"),
            ]
        );
    }
}
