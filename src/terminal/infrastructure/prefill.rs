//! Puts a command line on the first prompt of an interactive shell without running it.
//!
//! Linux disables `TIOCSTI`, so miau cannot type into the terminal. Each
//! supported shell gets a startup file that loads the operator's own
//! configuration and then fills the prompt.

use std::{fs, io, path::Path};
use tokio::process::Command;

const ORIGINAL_ZDOTDIR: &str = "MIAU_ZDOTDIR";

/// Prepares `command` to start `shell` with `line` on its prompt.
///
/// Returns `false`, and leaves `command` unchanged, for an unsupported shell.
/// `directory` must be absolute because the shell starts in another directory.
/// `line` must not contain quotes, backslashes, or control characters.
pub fn prefill(
    command: &mut Command,
    shell: &str,
    directory: &Path,
    line: &str,
) -> io::Result<bool> {
    match Path::new(shell).file_name().and_then(|name| name.to_str()) {
        Some("zsh") => {
            fs::create_dir_all(directory)?;
            fs::write(directory.join(".zshenv"), zsh_startup(line))?;
            if let Some(original) = std::env::var_os("ZDOTDIR") {
                command.env(ORIGINAL_ZDOTDIR, original);
            }
            command.env("ZDOTDIR", directory);
        }
        Some("bash") => {
            fs::create_dir_all(directory)?;
            let startup = directory.join("bashrc");
            fs::write(&startup, bash_startup(line))?;
            command.arg("--rcfile").arg(startup);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// Restores `ZDOTDIR` first, so zsh reads the operator's remaining startup files.
fn zsh_startup(line: &str) -> String {
    format!(
        r#"if (( ${{+{ORIGINAL_ZDOTDIR}}} )); then
  export ZDOTDIR="${ORIGINAL_ZDOTDIR}"
  unset {ORIGINAL_ZDOTDIR}
else
  unset ZDOTDIR
fi
[[ -r "${{ZDOTDIR:-$HOME}}/.zshenv" ]] && source "${{ZDOTDIR:-$HOME}}/.zshenv"
[[ -o interactive ]] && print -rz -- '{line}'
"#
    )
}

/// Bash cannot fill its prompt directly. The terminal answers the status query
/// `ESC [5n` with `ESC [0n`, and readline replaces that answer with the line.
fn bash_startup(line: &str) -> String {
    format!(
        r#"[ -r ~/.bashrc ] && . ~/.bashrc
bind '"\e[0n": "{line}"'
printf '\e[5n'
"#
    )
}

#[cfg(test)]
mod tests {
    use super::prefill;
    use std::{ffi::OsStr, fs, path::PathBuf};
    use tokio::process::Command;

    fn temporary_directory(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("miau-prefill-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        directory
    }

    #[test]
    fn zsh_starts_with_the_line_on_its_prompt() {
        let directory = temporary_directory("zsh");
        let mut command = Command::new("/usr/bin/zsh");
        assert!(prefill(&mut command, "/usr/bin/zsh", &directory, "miau op 1").unwrap());
        assert!(
            command
                .as_std()
                .get_envs()
                .any(|pair| pair == (OsStr::new("ZDOTDIR"), Some(directory.as_os_str())))
        );
        let startup = fs::read_to_string(directory.join(".zshenv")).unwrap();
        assert!(startup.ends_with("print -rz -- 'miau op 1'\n"));
        assert!(startup.contains("source \"${ZDOTDIR:-$HOME}/.zshenv\""));
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn bash_starts_with_the_line_on_its_prompt() {
        let directory = temporary_directory("bash");
        let mut command = Command::new("bash");
        assert!(prefill(&mut command, "bash", &directory, "miau op 1").unwrap());
        let startup = directory.join("bashrc");
        assert_eq!(
            command.as_std().get_args().collect::<Vec<_>>(),
            [OsStr::new("--rcfile"), startup.as_os_str()]
        );
        let text = fs::read_to_string(startup).unwrap();
        assert!(text.starts_with("[ -r ~/.bashrc ] && . ~/.bashrc\n"));
        assert!(text.contains(r#"bind '"\e[0n": "miau op 1"'"#));
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn an_unsupported_shell_starts_unchanged() {
        let directory = temporary_directory("other");
        let mut command = Command::new("sh");
        assert!(!prefill(&mut command, "sh", &directory, "miau op 1").unwrap());
        assert_eq!(command.as_std().get_args().count(), 0);
        assert_eq!(command.as_std().get_envs().count(), 0);
        assert!(!directory.exists());
    }
}
