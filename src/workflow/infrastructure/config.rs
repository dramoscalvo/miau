use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use directories::ProjectDirs;
use serde::Deserialize;
use thiserror::Error;

use crate::{execution::application::AgentConfig, workflow::domain::WorkflowConfig};

const DEFAULT_AGENTS: &str = include_str!("../../../agents.toml");
const DEFAULT_WORKFLOW: &str = include_str!("../../../workflow.toml");
const DEFAULT_PLANNER_ROLE: &str = include_str!("../../../roles/planner.md");
const DEFAULT_CRITIC_ROLE: &str = include_str!("../../../roles/critic.md");
const DEFAULT_IMPLEMENTER_ROLE: &str = include_str!("../../../roles/implementer.md");
const DEFAULT_REVIEWER_ROLE: &str = include_str!("../../../roles/reviewer.md");
const DEFAULT_FUNCTIONAL_REVIEWER_ROLE: &str =
    include_str!("../../../roles/functional-reviewer.md");
const DEFAULT_ARCHITECTURE_REVIEWER_ROLE: &str =
    include_str!("../../../roles/architecture-reviewer.md");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    pub agents: PathBuf,
    pub workflow: PathBuf,
    pub roles: PathBuf,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid TOML in {path}: {source}")]
    Toml {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("configuration directory is unavailable")]
    NoConfigDirectory,
    #[error("cannot create configuration directory {path}: {source}")]
    CreateDirectory {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot install default configuration at {path}: {source}")]
    Install {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

pub fn config_dir() -> Result<PathBuf, ConfigError> {
    ProjectDirs::from("dev", "miau", "miau")
        .map(|project| project.config_dir().to_path_buf())
        .ok_or(ConfigError::NoConfigDirectory)
}

pub fn ensure_config() -> Result<ConfigPaths, ConfigError> {
    ensure_config_at(&config_dir()?)
}

pub fn load_agents(path: &Path) -> Result<HashMap<String, AgentConfig>, ConfigError> {
    load(path)
}
pub fn load_workflow(path: &Path) -> Result<WorkflowConfig, ConfigError> {
    load(path)
}

fn load<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, ConfigError> {
    let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    toml::from_str(&text).map_err(|source| ConfigError::Toml {
        path: path.to_path_buf(),
        source,
    })
}

fn ensure_config_at(directory: &Path) -> Result<ConfigPaths, ConfigError> {
    let roles = directory.join("roles");
    create_directory(directory)?;
    create_directory(&roles)?;

    let agents = directory.join("agents.toml");
    let workflow = directory.join("workflow.toml");
    write_default(&agents, DEFAULT_AGENTS)?;
    write_default(&workflow, DEFAULT_WORKFLOW)?;
    write_default(&roles.join("planner.md"), DEFAULT_PLANNER_ROLE)?;
    write_default(&roles.join("critic.md"), DEFAULT_CRITIC_ROLE)?;
    write_default(&roles.join("implementer.md"), DEFAULT_IMPLEMENTER_ROLE)?;
    write_default(&roles.join("reviewer.md"), DEFAULT_REVIEWER_ROLE)?;
    write_default(
        &roles.join("functional-reviewer.md"),
        DEFAULT_FUNCTIONAL_REVIEWER_ROLE,
    )?;
    write_default(
        &roles.join("architecture-reviewer.md"),
        DEFAULT_ARCHITECTURE_REVIEWER_ROLE,
    )?;

    Ok(ConfigPaths {
        agents,
        workflow,
        roles,
    })
}

fn create_directory(path: &Path) -> Result<(), ConfigError> {
    fs::create_dir_all(path).map_err(|source| ConfigError::CreateDirectory {
        path: path.to_path_buf(),
        source,
    })
}

fn write_default(path: &Path, contents: &str) -> Result<(), ConfigError> {
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(source) => {
            return Err(ConfigError::Install {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    file.write_all(contents.as_bytes())
        .map_err(|source| ConfigError::Install {
            path: path.to_path_buf(),
            source,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_directory(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "miau-config-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ))
    }

    #[test]
    fn ensure_config_at_writes_embedded_defaults_to_an_empty_directory() {
        let directory = temporary_directory("defaults");

        let paths = ensure_config_at(&directory).unwrap();

        assert_eq!(fs::read_to_string(paths.agents).unwrap(), DEFAULT_AGENTS);
        assert_eq!(
            fs::read_to_string(paths.workflow).unwrap(),
            DEFAULT_WORKFLOW
        );
        assert_eq!(
            fs::read_to_string(paths.roles.join("planner.md")).unwrap(),
            DEFAULT_PLANNER_ROLE
        );

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ensure_config_at_installs_a_role_for_each_default_workflow_step() {
        let directory = temporary_directory("roles");

        let paths = ensure_config_at(&directory).unwrap();

        let workflow: WorkflowConfig = toml::from_str(DEFAULT_WORKFLOW).unwrap();
        for role in workflow
            .nodes
            .iter()
            .filter_map(|node| node.role.as_deref())
        {
            assert!(
                paths.roles.join(format!("{role}.md")).is_file(),
                "missing role {role}"
            );
        }

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn ensure_config_at_preserves_existing_configuration() {
        let directory = temporary_directory("preserves");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("agents.toml"), "user configuration").unwrap();

        let paths = ensure_config_at(&directory).unwrap();

        assert_eq!(
            fs::read_to_string(paths.agents).unwrap(),
            "user configuration"
        );

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn embedded_claude_defaults_to_opus_5_6() {
        let agents: HashMap<String, AgentConfig> = toml::from_str(DEFAULT_AGENTS).unwrap();
        assert_eq!(agents["claude"].model(), Some("claude-opus-5-6"));
    }

    #[test]
    fn embedded_claude_allows_project_quality_analysis() {
        let agents: HashMap<String, AgentConfig> = toml::from_str(DEFAULT_AGENTS).unwrap();
        let args = &agents["claude"].args;
        let allowlist = &args[args.iter().position(|arg| arg == "--allowedTools").unwrap() + 1];
        for command in [
            "quality:local",
            "coverage:unit",
            "coverage:gate",
            "crap",
            "crap:coverage",
            "crap:report",
            "crap:check",
            "dry",
            "mutation",
            "mutation:changed",
        ] {
            assert!(
                allowlist.contains(&format!("Bash(pnpm {command}:*)")),
                "missing permission for pnpm {command}"
            );
        }
    }

    #[test]
    fn embedded_claude_allows_scoped_test_and_lint_scripts() {
        let agents: HashMap<String, AgentConfig> = toml::from_str(DEFAULT_AGENTS).unwrap();
        let args = &agents["claude"].args;
        let allowlist = &args[args.iter().position(|arg| arg == "--allowedTools").unwrap() + 1];
        // `Bash(pnpm test:*)` matches `pnpm test <args>` only, not `pnpm test:unit`.
        for command in [
            "test:unit",
            "test:integration",
            "test:e2e",
            "test:file",
            "lint:server",
        ] {
            assert!(
                allowlist.contains(&format!("Bash(pnpm {command}:*)")),
                "missing permission for pnpm {command}"
            );
        }
    }

    #[test]
    fn embedded_claude_allows_every_package_script_but_no_other_package_manager_command() {
        let agents: HashMap<String, AgentConfig> = toml::from_str(DEFAULT_AGENTS).unwrap();
        let args = &agents["claude"].args;
        let allowlist = &args[args.iter().position(|arg| arg == "--allowedTools").unwrap() + 1];
        for manager in ["pnpm", "npm", "yarn", "bun"] {
            assert!(
                allowlist.contains(&format!("Bash({manager} run:*)")),
                "missing permission for {manager} run"
            );
            // The bare form also permits commands such as `install`, `dlx`, and `publish`.
            assert!(!allowlist.contains(&format!("Bash({manager}:*)")));
        }
        assert!(!allowlist.contains("sudo"));
    }

    #[test]
    fn embedded_claude_allows_project_local_binaries() {
        let agents: HashMap<String, AgentConfig> = toml::from_str(DEFAULT_AGENTS).unwrap();
        let args = &agents["claude"].args;
        let allowlist = &args[args.iter().position(|arg| arg == "--allowedTools").unwrap() + 1];
        // A workspace package calls the binaries of the root project through `../`.
        for directory in ["./node_modules/.bin", "../node_modules/.bin"] {
            for binary in ["tsc", "prettier", "eslint"] {
                assert!(
                    allowlist.contains(&format!("Bash({directory}/{binary}:*)")),
                    "missing permission for {directory}/{binary}"
                );
            }
        }
    }

    #[test]
    fn embedded_claude_may_ask_the_operator_to_run_a_command() {
        let agents: HashMap<String, AgentConfig> = toml::from_str(DEFAULT_AGENTS).unwrap();
        assert!(
            agents["claude"]
                .args
                .iter()
                .any(|argument| argument.contains("Bash(miau ask:*)"))
        );
    }

    #[test]
    fn embedded_codex_discussion_runs_without_the_shared_daemon() {
        let agents: HashMap<String, AgentConfig> = toml::from_str(DEFAULT_AGENTS).unwrap();
        // The shared Codex daemon keeps a discussed session open for 60 seconds after the
        // discussion closes. A resume in that time fails with "already has an active writer".
        assert_eq!(
            agents["codex"].discuss_args,
            ["resume", "{session}", "--no-daemon"]
        );
    }

    #[test]
    fn embedded_workflow_starts_implementation_and_each_review_fresh() {
        let workflow: WorkflowConfig = toml::from_str(DEFAULT_WORKFLOW).unwrap();
        let groups: Vec<_> = workflow
            .nodes
            .iter()
            .map(|node| {
                (
                    node.name.as_str(),
                    node.agent.as_deref(),
                    node.session_group.as_deref(),
                )
            })
            .collect();

        assert_eq!(
            groups,
            [
                ("plan", Some("claude"), Some("delivery")),
                ("critique", Some("codex"), Some("assurance")),
                ("implement", Some("claude"), None),
                ("review-functionality", Some("codex"), None),
                ("review-architecture", Some("codex"), None),
            ]
        );
    }

    #[test]
    fn embedded_workflow_does_not_run_a_diagram_by_default() {
        let workflow: WorkflowConfig = toml::from_str(DEFAULT_WORKFLOW).unwrap();
        let names: Vec<_> = workflow
            .nodes
            .iter()
            .map(|node| node.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "plan",
                "critique",
                "implement",
                "review-functionality",
                "review-architecture",
            ]
        );
        assert!(workflow.nodes.iter().all(|node| node.command.is_none()));
    }
}
