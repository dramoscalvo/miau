//! Execution requests and outbound agent-adapter port.

pub mod operator;

use std::path::PathBuf;

use serde::Deserialize;

use super::domain::Event;

#[derive(Debug, Clone, Deserialize)]
pub struct AgentConfig {
    pub bin: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub resume_args: Vec<String>,
    #[serde(default)]
    pub resume_insert_at: Option<usize>,
    #[serde(default)]
    pub schema_args: Vec<String>,
    #[serde(default)]
    pub discuss_args: Vec<String>,
    /// Models offered in the step popup; empty offers the latest models of the parser's provider.
    #[serde(default)]
    pub models: Vec<String>,
    pub parser: String,
}

impl AgentConfig {
    /// Model explicitly requested by the configured command, which may be an alias.
    pub fn model(&self) -> Option<&str> {
        self.args
            .windows(2)
            .find(|pair| pair[0] == "--model")
            .map(|pair| pair[1].as_str())
    }

    /// Models offered in the step popup. The configured model comes first when the list does
    /// not name it, so that it can always be chosen again.
    pub fn model_choices(&self) -> Vec<String> {
        let mut choices = if self.models.is_empty() {
            let latest: &[&str] = match self.parser.as_str() {
                "claude" => &["claude-fable-5-2", "claude-opus-5-5", "claude-sonnet-5-5"],
                "codex" => &["gpt-6.2-sol", "gpt-6.2-astra"],
                _ => &[],
            };
            latest.iter().map(|model| (*model).to_owned()).collect()
        } else {
            self.models.clone()
        };
        if let Some(configured) = self.model()
            && !choices.iter().any(|model| model == configured)
        {
            choices.insert(0, configured.to_owned());
        }
        choices
    }

    pub fn effort(&self) -> Option<&str> {
        self.effort.as_deref().or_else(|| {
            self.args
                .windows(2)
                .find(|pair| pair[0] == "--effort")
                .map(|pair| pair[1].as_str())
                .or_else(|| {
                    self.args.iter().find_map(|argument| {
                        argument
                            .strip_prefix("model_reasoning_effort=")
                            .map(|value| value.trim_matches(['\"', '\'']))
                    })
                })
        })
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub prompt: String,
    pub cwd: PathBuf,
    pub resume: Option<String>,
    pub schema: Option<PathBuf>,
    /// Model chosen for this run, which replaces the model in the configured arguments.
    pub model: Option<String>,
    /// Extra environment variables for the started process.
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub bin: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

pub trait AgentAdapter: Send + Sync + 'static {
    fn agent_name(&self) -> &str;
    fn command(&self, request: &Request) -> CommandSpec;
    fn parse_line(&self, line: &str) -> Option<Event>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(args: &[&str]) -> AgentConfig {
        AgentConfig {
            bin: "agent".into(),
            args: args.iter().map(|value| (*value).into()).collect(),
            effort: None,
            resume_args: vec![],
            resume_insert_at: None,
            schema_args: vec![],
            discuss_args: vec![],
            models: vec![],
            parser: "codex".into(),
        }
    }

    #[test]
    fn model_choices_offer_the_latest_models_of_the_provider() {
        let mut claude = config(&["--model", "claude-opus-5-5"]);
        claude.parser = "claude".into();
        assert_eq!(
            claude.model_choices(),
            ["claude-fable-5-2", "claude-opus-5-5", "claude-sonnet-5-5"]
        );
        assert_eq!(
            config(&[]).model_choices(),
            ["gpt-6.2-sol", "gpt-6.2-astra"]
        );
    }

    #[test]
    fn model_choices_put_a_configured_model_outside_the_list_first() {
        let mut agent = config(&["--model", "opus"]);
        agent.models = vec!["claude-fable-5-2".into()];
        assert_eq!(agent.model_choices(), ["opus", "claude-fable-5-2"]);
        agent.parser = "unknown".into();
        agent.models.clear();
        assert_eq!(agent.model_choices(), ["opus"]);
    }

    #[test]
    fn effort_reads_claude_argument_for_existing_configuration() {
        assert_eq!(config(&["--effort", "high"]).effort(), Some("high"));
    }

    #[test]
    fn effort_reads_codex_override_for_existing_configuration() {
        assert_eq!(
            config(&["-c", "model_reasoning_effort=\"medium\""]).effort(),
            Some("medium")
        );
    }
}
