use regex::Regex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCommand {
    pub shell: String,
    pub command: String,
}

pub fn find_shell_commands(text: &str) -> Vec<ShellCommand> {
    let fence =
        Regex::new(r"(?is)```(bash|sh|shell|cmd|powershell|pwsh|zsh)\b[^\r\n]*\r?\n(.*?)```")
            .expect("shell fence regex is valid");
    let mut commands = Vec::new();
    for captures in fence.captures_iter(text) {
        let shell = captures[1].to_ascii_lowercase();
        for line in captures[2].lines() {
            let command = line.trim();
            if command.is_empty() || is_comment(&shell, command) {
                continue;
            }
            commands.push(ShellCommand {
                shell: shell.clone(),
                command: command.to_string(),
            });
        }
    }
    commands
}

fn is_comment(shell: &str, line: &str) -> bool {
    if line.starts_with('#') {
        return true;
    }
    matches!(shell, "cmd" | "powershell" | "pwsh")
        && (line.to_ascii_lowercase().starts_with("rem ")
            || line.to_ascii_lowercase() == "rem"
            || line.starts_with("::"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_supported_shell_fences_and_skips_comments() {
        let text = "```python\nprint('ignored')\n```\n```bash\n# a note\ncargo test\n\n```\n```powershell\n# note\nGet-ChildItem\n```\n```diff\n+not a command\n```";
        let commands = find_shell_commands(text);
        assert_eq!(
            commands,
            vec![
                ShellCommand {
                    shell: "bash".to_string(),
                    command: "cargo test".to_string(),
                },
                ShellCommand {
                    shell: "powershell".to_string(),
                    command: "Get-ChildItem".to_string(),
                },
            ]
        );
    }

    #[test]
    fn ignores_comment_only_shell_lines() {
        let commands = find_shell_commands("```cmd\nREM note\n:: note\necho ok\n```");
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].command, "echo ok");
    }
}
