use crate::llm::model_info::ServedWindow;
use crate::prompts::TOOLS_FORMAT;
pub use persuader_models::alias::resolve_model;

/// Where [`ModelSettings::context_window`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSource {
    /// The server has said so.
    Server,
    /// Metadata, the model library or what the server said some time ago.
    Known,
    /// Nobody has named a size; it is only a guess by the name of the model.
    Guess,
}

/// Whether the server still has to be asked for the context window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowCheck {
    /// It was not asked, or did not answer.
    Open,
    /// It was asked before the model answered. Some servers load a model with
    /// its first request and know only then how large its context is.
    BeforeUse,
    /// There is nothing more to learn.
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSettings {
    pub name: String,
    pub edit_format: String,
    pub context_window: usize,
    pub window_source: WindowSource,
    pub window_check: WindowCheck,
    pub editor_model: String,
    pub editor_edit_format: String,
    pub use_repo_map: bool,
    pub lazy: bool,
    pub overeager: bool,
    pub examples_as_sys_msg: bool,
    pub reminder: String,
}

#[derive(Debug, Clone, Copy)]
struct ModelDefaults {
    name: &'static str,
    edit_format: &'static str,
    use_repo_map: bool,
    lazy: bool,
    overeager: bool,
    examples_as_sys_msg: bool,
    reminder: &'static str,
}

const MODEL_DEFAULTS: &[ModelDefaults] = &[
    ModelDefaults {
        name: "anthropic/claude-sonnet-4-6",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "anthropic/claude-opus-4-7",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: true,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "anthropic/claude-haiku-4-5",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "anthropic/claude-3-7-sonnet-latest",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "anthropic/claude-3-opus-latest",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gpt-4o",
        edit_format: "diff",
        use_repo_map: true,
        lazy: true,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gpt-4o-mini",
        edit_format: "whole",
        use_repo_map: true,
        lazy: true,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gpt-4.1",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gpt-4.1-mini",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "o1-mini",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "o3-mini",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "deepseek/deepseek-chat",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "deepseek/deepseek-reasoner",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gemini/gemini-flash-latest",
        edit_format: "diff-fenced",
        use_repo_map: true,
        lazy: false,
        overeager: true,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gemini/gemini-2.5-pro",
        edit_format: "diff-fenced",
        use_repo_map: true,
        lazy: false,
        overeager: true,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gemini/gemini-3-pro-preview",
        edit_format: "diff-fenced",
        use_repo_map: true,
        lazy: false,
        overeager: true,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gemini/gemini-2.5-flash-lite",
        edit_format: "diff-fenced",
        use_repo_map: true,
        lazy: false,
        overeager: true,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "xai/grok-3-beta",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gpt-4-0613",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gpt-4-1106-preview",
        edit_format: "udiff",
        use_repo_map: true,
        lazy: true,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "gpt-3.5-turbo",
        edit_format: "whole",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: false,
        reminder: "sys",
    },
    ModelDefaults {
        name: "openrouter/anthropic/claude-sonnet-4-6",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "openrouter/openrouter/quasar-alpha",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
    ModelDefaults {
        name: "openrouter/openrouter/optimus-alpha",
        edit_format: "diff",
        use_repo_map: true,
        lazy: false,
        overeager: false,
        examples_as_sys_msg: true,
        reminder: "sys",
    },
];

#[derive(Debug, Clone, Copy)]
struct EditorModelDefaults {
    name: &'static str,
    model: &'static str,
    edit_format: &'static str,
}

const EDITOR_MODEL_DEFAULTS: &[EditorModelDefaults] = &[
    EditorModelDefaults {
        name: "anthropic/claude-sonnet-4-6",
        model: "anthropic/claude-sonnet-4-6",
        edit_format: "editor-diff",
    },
    EditorModelDefaults {
        name: "anthropic/claude-opus-4-7",
        model: "anthropic/claude-sonnet-4-6",
        edit_format: "editor-diff",
    },
    EditorModelDefaults {
        name: "gpt-4o",
        model: "gpt-4o",
        edit_format: "editor-diff",
    },
    EditorModelDefaults {
        name: "gpt-4.1",
        model: "gpt-4.1-mini",
        edit_format: "editor-diff",
    },
    EditorModelDefaults {
        name: "o1-mini",
        model: "gpt-4o",
        edit_format: "editor-diff",
    },
    EditorModelDefaults {
        name: "o3-mini",
        model: "gpt-4o",
        edit_format: "editor-diff",
    },
    EditorModelDefaults {
        name: "deepseek/deepseek-reasoner",
        model: "deepseek/deepseek-chat",
        edit_format: "editor-diff",
    },
];

/// Context window of `model`: model metadata (LiteLLM database and local
/// metadata files) first, then a heuristic based on the model name.
pub fn context_window(model: &str) -> (usize, WindowSource) {
    match crate::llm::model_info::context_window(model) {
        Some(size) => (size, WindowSource::Known),
        None => (fallback_context_window(model), WindowSource::Guess),
    }
}

fn fallback_context_window(model: &str) -> usize {
    let lower = model.to_ascii_lowercase();
    if lower.contains("claude") {
        200_000
    } else if lower.contains("gpt-4o") || lower.contains("gemini") {
        128_000
    } else if lower.contains("deepseek") {
        64_000
    } else {
        32_000
    }
}

impl ModelSettings {
    pub fn from_name(name: &str, format: Option<&str>) -> Self {
        Self::from_name_with_options(name, format, None, None, None, None)
    }

    pub fn from_name_with_options(
        name: &str,
        format: Option<&str>,
        editor_model: Option<&str>,
        editor_format: Option<&str>,
        lazy: Option<bool>,
        overeager: Option<bool>,
    ) -> Self {
        let name = resolve_model(name);
        let defaults = find_defaults(&name);
        let default_edit_format = defaults.map_or("whole", |settings| settings.edit_format);
        let edit_format = format.unwrap_or(default_edit_format).to_string();
        let editor_defaults = find_editor_defaults(&name);
        let editor_model = editor_model.map(resolve_model).unwrap_or_else(|| {
            editor_defaults.map_or_else(|| name.clone(), |settings| resolve_model(settings.model))
        });
        // Who edits with tools does so in architect mode, too.
        let editor_format = editor_format.or(format.filter(|format| *format == TOOLS_FORMAT));
        let editor_edit_format = editor_format.map(str::to_string).unwrap_or_else(|| {
            editor_defaults.map_or_else(
                || edit_format.clone(),
                |settings| settings.edit_format.to_string(),
            )
        });
        let (context_window, window_source) = context_window(&name);
        Self {
            name,
            edit_format,
            context_window,
            window_source,
            window_check: WindowCheck::Open,
            editor_model,
            editor_edit_format,
            use_repo_map: defaults.map_or(true, |settings| settings.use_repo_map),
            lazy: lazy.unwrap_or_else(|| defaults.is_some_and(|settings| settings.lazy)),
            overeager: overeager
                .unwrap_or_else(|| defaults.is_some_and(|settings| settings.overeager)),
            examples_as_sys_msg: defaults.is_some_and(|settings| settings.examples_as_sys_msg),
            reminder: defaults
                .map_or("sys", |settings| settings.reminder)
                .to_string(),
        }
    }

    /// Takes over what the server said about the context window; `used`: the
    /// model has answered before the server was asked.
    pub fn adopt_window(&mut self, served: ServedWindow, used: bool) {
        match served {
            ServedWindow::Reported(size) => {
                self.context_window = size;
                self.window_source = WindowSource::Server;
            }
            ServedWindow::Unreachable(Some(size)) => {
                self.context_window = size;
                self.window_source = WindowSource::Known;
            }
            ServedWindow::Unreachable(None) | ServedWindow::NotReported => {}
        }
        self.window_check = match served {
            ServedWindow::Unreachable(_) => WindowCheck::Open,
            _ if used => WindowCheck::Done,
            _ => WindowCheck::BeforeUse,
        };
    }

    /// Takes over the size a server named when it refused a request.
    pub fn limit_window(&mut self, size: usize) {
        self.adopt_window(ServedWindow::Reported(size), true);
    }
}

fn find_defaults(name: &str) -> Option<&'static ModelDefaults> {
    let name = claude_cli_defaults_name(name)
        .unwrap_or(name)
        .to_ascii_lowercase();
    let unprefixed = name.split_once('/').map_or(name.as_str(), |(_, rest)| rest);
    MODEL_DEFAULTS.iter().find(|defaults| {
        defaults.name.eq_ignore_ascii_case(&name)
            || defaults.name.eq_ignore_ascii_case(unprefixed)
            || defaults
                .name
                .rsplit('/')
                .next()
                .is_some_and(|model| model.eq_ignore_ascii_case(unprefixed))
    })
}

/// The Anthropic model whose settings (edit format, ...) a `claude-cli` model uses: the
/// Claude Code CLI aliases `opus`, `haiku` and `sonnet`, or the full model name. The CLI's
/// default model counts as Sonnet.
fn claude_cli_defaults_name(name: &str) -> Option<&'static str> {
    if !crate::llm::claude_cli::is_claude_cli(name) {
        return None;
    }
    let model = crate::llm::claude_cli::cli_model(name)
        .unwrap_or("sonnet")
        .to_ascii_lowercase();
    let model = model.strip_prefix("anthropic/").unwrap_or(&model);
    if let Some(defaults) = MODEL_DEFAULTS.iter().find(|defaults| {
        defaults
            .name
            .strip_prefix("anthropic/")
            .is_some_and(|known| known == model)
    }) {
        return Some(defaults.name);
    }
    Some(if model.contains("opus") {
        "anthropic/claude-opus-4-7"
    } else if model.contains("haiku") {
        "anthropic/claude-haiku-4-5"
    } else {
        "anthropic/claude-sonnet-4-6"
    })
}

fn find_editor_defaults(name: &str) -> Option<&'static EditorModelDefaults> {
    let name = name.to_ascii_lowercase();
    let unprefixed = name.split_once('/').map_or(name.as_str(), |(_, rest)| rest);
    EDITOR_MODEL_DEFAULTS.iter().find(|settings| {
        settings.name.eq_ignore_ascii_case(&name)
            || settings.name.eq_ignore_ascii_case(unprefixed)
            || settings
                .name
                .rsplit('/')
                .next()
                .is_some_and(|model| model.eq_ignore_ascii_case(unprefixed))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_cli_models_use_the_settings_of_their_anthropic_model() {
        let sonnet = ModelSettings::from_name("claude-cli/sonnet", None);
        assert_eq!(sonnet.name, "claude-cli/sonnet");
        assert_eq!(sonnet.edit_format, "diff");
        // The editor model stays on the CLI instead of switching to the API provider.
        assert_eq!(sonnet.editor_model, "claude-cli/sonnet");
        assert!(sonnet.context_window >= 200_000);
        assert!(sonnet.examples_as_sys_msg);
        assert!(ModelSettings::from_name("claude-cli/opus", None).overeager);
        assert!(!ModelSettings::from_name("claude-cli", None).overeager);
        assert_eq!(
            ModelSettings::from_name("claude-cli/claude-haiku-4-5", None).edit_format,
            "diff"
        );
    }

    #[test]
    fn resolves_common_aliases_and_providers() {
        assert_eq!(resolve_model("sonnet"), "anthropic/claude-sonnet-4-6");
        assert_eq!(resolve_model("4o"), "gpt-4o");
        assert_eq!(resolve_model("deepseek"), "deepseek/deepseek-chat");
        assert_eq!(resolve_model("r1"), "deepseek/deepseek-reasoner");
        assert_eq!(resolve_model("flash"), "gemini/gemini-flash-latest");
        assert_eq!(resolve_model("gemini"), "gemini/gemini-3-pro-preview");
        assert_eq!(
            resolve_model("gemini-exp"),
            "gemini/gemini-2.5-pro-exp-03-25"
        );
        assert_eq!(
            resolve_model("quasar"),
            "openrouter/openrouter/quasar-alpha"
        );
        assert_eq!(resolve_model("opus"), "anthropic/claude-opus-4-7");
        assert_eq!(resolve_model("vendor/custom"), "vendor/custom");
        assert_eq!(
            resolve_model("openai/qwen3.8-dflash2-27b-FLM"),
            "openai/qwen3.8-dflash2-27b-FLM"
        );
        assert_eq!(resolve_model(" Sonnet "), "anthropic/claude-sonnet-4-6");
    }

    #[test]
    fn resolves_settings_and_unknown_model_fallbacks() {
        let sonnet = ModelSettings::from_name("sonnet", None);
        assert_eq!(sonnet.edit_format, "diff");
        assert_eq!(sonnet.editor_model, "anthropic/claude-sonnet-4-6");
        assert_eq!(sonnet.editor_edit_format, "editor-diff");
        let gpt = ModelSettings::from_name("4o", None);
        assert!(gpt.lazy);
        assert!(gpt.examples_as_sys_msg);
        let mini = ModelSettings::from_name("4o-mini", None);
        assert_eq!(mini.edit_format, "whole");
        assert!(mini.lazy);
        assert!(mini.use_repo_map);
        let turbo = ModelSettings::from_name("4-turbo", None);
        assert_eq!(turbo.edit_format, "udiff");
        assert!(turbo.lazy);
        let model = ModelSettings::from_name("vendor/unknown", None);
        assert_eq!(model.edit_format, "whole");
        assert!(model.use_repo_map);
    }

    /// Dummy integration test: the default `.persuader.model.metadata.json`
    /// of the project configures `openai/qwen/qwen3-coder-30b`.
    #[test]
    fn project_model_metadata_configures_the_default_model() {
        const MODEL: &str = "openai/qwen/qwen3-coder-30b";
        // A project metadata file in the format of the LiteLLM database
        // (`persuader_models::info::MODEL_METADATA_URL`), including its `sample_spec` entry.
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let path = crate::llm::model_info::default_metadata_files(root, Some(root))
            .pop()
            .unwrap();
        assert_eq!(path, root.join(crate::llm::model_info::METADATA_FILE));
        std::fs::write(
            &path,
            serde_json::json!({
                "sample_spec": {
                    "max_input_tokens": "max input tokens, if the provider specifies it",
                    "litellm_provider": "one of https://docs.litellm.ai/docs/providers",
                    "mode": "one of: chat, embedding, completion, image_generation, ..."
                },
                MODEL: {
                    "max_tokens": 32_768,
                    "max_input_tokens": 65_535,
                    "max_output_tokens": 32_768,
                    "litellm_provider": "openai",
                    "mode": "chat"
                }
            })
            .to_string(),
        )
        .unwrap();

        let mut info = crate::llm::model_info::ModelInfo::default();
        info.merge_file(&path).unwrap();
        assert_eq!(info.context_window(MODEL), Some(65_535));
        let entry = info.get(MODEL).unwrap();
        assert_eq!(entry["litellm_provider"], "openai");
        assert_eq!(entry["mode"], "chat");
        assert!(entry["max_output_tokens"].as_u64().unwrap() < 65_535);

        assert_eq!(fallback_context_window(MODEL), 32_000);
        crate::llm::model_info::init(info);
        let settings =
            ModelSettings::from_name_with_options(MODEL, None, Some(MODEL), None, None, None);
        assert_eq!(settings.name, MODEL);
        assert_eq!(settings.context_window, 65_535);
        assert_eq!(settings.editor_model, MODEL);
        assert_eq!(settings.edit_format, "whole");
        assert_eq!(settings.editor_edit_format, "whole");
        assert!(settings.use_repo_map);
        assert!(!settings.lazy);
        assert!(!settings.overeager);
        assert_eq!(settings.reminder, "sys");
    }

    #[test]
    fn who_edits_with_tools_does_so_in_architect_mode_too() {
        let sonnet = ModelSettings::from_name("sonnet", Some(TOOLS_FORMAT));
        assert_eq!(sonnet.edit_format, TOOLS_FORMAT);
        assert_eq!(sonnet.editor_edit_format, TOOLS_FORMAT);
        let own = ModelSettings::from_name_with_options(
            "sonnet",
            Some(TOOLS_FORMAT),
            None,
            Some("diff"),
            None,
            None,
        );
        assert_eq!(own.editor_edit_format, "diff");
    }
}
