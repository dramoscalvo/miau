//! Run aggregate and lifecycle value types.

pub mod diagram;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf, time::Duration};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    /// Short human label shown in the run list; older runs have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub project: PathBuf,
    pub spec: Option<PathBuf>,
    pub nodes: Vec<Node>,
    pub cursor: usize,
    pub channel: Vec<ChannelEntry>,
    pub created_at: DateTime<Utc>,
}

/// Maximum display width of a title taken from an initial prompt.
const PROMPT_TITLE_WIDTH: usize = 80;

impl Run {
    /// Name an untitled run after the first nonblank line of its initial prompt.
    pub fn name_from_prompt(&mut self, prompt: &str) {
        if self.title.is_some() {
            return;
        }
        self.title = prompt
            .lines()
            .map(|line| line.trim().trim_start_matches('#').trim())
            .find(|line| !line.is_empty())
            .map(|line| truncate(line, PROMPT_TITLE_WIDTH));
    }

    /// Replace the title; a blank title removes it.
    pub fn rename(&mut self, title: &str) {
        let title = title.trim();
        self.title = (!title.is_empty()).then(|| title.to_owned());
    }

    /// Use `model` for one step; a blank or configured model returns the step to the configuration.
    pub fn choose_step_model(
        &mut self,
        step: usize,
        model: &str,
        configured: Option<&str>,
    ) -> Result<(), StepChangeError> {
        let node = self.agent_step_mut(step)?;
        let model = model.trim();
        node.model = (!model.is_empty() && Some(model) != configured).then(|| model.to_owned());
        Ok(())
    }

    /// Give a step that has not started to another agent. The model and session of the old
    /// agent do not apply to the new one, so the step uses the configured model in a new session.
    pub fn choose_step_agent(&mut self, step: usize, agent: &str) -> Result<(), StepChangeError> {
        let node = self.unstarted_agent_step_mut(step)?;
        if node.agent != agent {
            node.agent = agent.to_owned();
            node.model = None;
            node.session_group = None;
        }
        Ok(())
    }

    /// The earlier step whose session this step continues, if any. A step continues the newest
    /// earlier step of the same agent in the same session group.
    pub fn session_source(&self, step: usize) -> Option<usize> {
        let node = self.nodes.get(step)?;
        if node.command.is_some() {
            return None;
        }
        let group = node
            .session_group
            .as_deref()
            .filter(|group| !group.is_empty())?;
        (0..step).rev().find(|&earlier| {
            let candidate = &self.nodes[earlier];
            candidate.command.is_none()
                && candidate.agent == node.agent
                && candidate.session_group.as_deref() == Some(group)
        })
    }

    /// Earlier steps whose session this step can continue: one step for each session of the
    /// same agent, the newest step of that session.
    pub fn session_choices(&self, step: usize) -> Vec<usize> {
        let Some(node) = self.nodes.get(step) else {
            return Vec::new();
        };
        let same_agent = |index: &usize| {
            let candidate = &self.nodes[*index];
            candidate.command.is_none() && candidate.agent == node.agent
        };
        (0..step.min(self.nodes.len()))
            .filter(same_agent)
            .filter(|&earlier| {
                let group = self.nodes[earlier]
                    .session_group
                    .as_deref()
                    .filter(|group| !group.is_empty());
                group.is_none_or(|group| {
                    !(earlier + 1..step)
                        .filter(same_agent)
                        .any(|later| self.nodes[later].session_group.as_deref() == Some(group))
                })
            })
            .collect()
    }

    /// Make a step that has not started continue the session of an earlier step, or start a
    /// new session when `from` is `None`.
    pub fn continue_session(
        &mut self,
        step: usize,
        from: Option<usize>,
    ) -> Result<(), StepChangeError> {
        self.unstarted_agent_step_mut(step)?;
        let Some(from) = from else {
            self.nodes[step].session_group = None;
            return Ok(());
        };
        if !self.session_choices(step).contains(&from) {
            return Err(StepChangeError::Session);
        }
        let group = match self.nodes[from]
            .session_group
            .clone()
            .filter(|group| !group.is_empty())
        {
            Some(group) => group,
            None => {
                let group = self.unused_group_name(&self.nodes[from].name);
                self.nodes[from].session_group = Some(group.clone());
                group
            }
        };
        self.nodes[step].session_group = Some(group);
        Ok(())
    }

    /// `name`, or `name-2`, `name-3`, and so on, whichever no step uses as its session group.
    fn unused_group_name(&self, name: &str) -> String {
        let used = |group: &str| {
            self.nodes
                .iter()
                .any(|node| node.session_group.as_deref() == Some(group))
        };
        std::iter::once(name.to_owned())
            .chain((2..).map(|number| format!("{name}-{number}")))
            .find(|group| !used(group))
            .unwrap_or_else(|| name.to_owned())
    }

    fn agent_step_mut(&mut self, step: usize) -> Result<&mut Node, StepChangeError> {
        let node = self.nodes.get_mut(step).ok_or(StepChangeError::NoStep)?;
        if node.command.is_some() {
            return Err(StepChangeError::Command);
        }
        Ok(node)
    }

    fn unstarted_agent_step_mut(&mut self, step: usize) -> Result<&mut Node, StepChangeError> {
        let node = self.agent_step_mut(step)?;
        if node.has_started() {
            return Err(StepChangeError::Started);
        }
        Ok(node)
    }

    pub fn current(&self) -> Option<&Node> {
        self.nodes.get(self.cursor)
    }
    pub fn current_mut(&mut self) -> Option<&mut Node> {
        self.nodes.get_mut(self.cursor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    pub agent: String,
    pub role: String,
    pub writes: String,
    pub status: NodeStatus,
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_group: Option<String>,
    pub duration: Option<Duration>,
    pub attempts: u32,
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub skip_if_no_python_changes: bool,
    /// Model chosen for this step; `None` uses the configured model of the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Node {
    /// Whether the step has run or was skipped; its agent and session are then fixed.
    pub fn has_started(&self) -> bool {
        self.attempts > 0 || self.status != NodeStatus::Pending
    }
}

/// Why a change to the agent, model, or session of a step was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepChangeError {
    NoStep,
    Command,
    Started,
    Session,
}

impl fmt::Display for StepChangeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoStep => "the run has no such step",
            Self::Command => "a command step has no agent, model, or session",
            Self::Started => "the step has started; only its model can change",
            Self::Session => "the step can only continue a session of the same agent",
        })
    }
}

impl std::error::Error for StepChangeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeStatus {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    Approve,
    Revise { note: String },
    ReturnToPrevious,
    Edit,
    Skip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelEntry {
    pub at: DateTime<Utc>,
    pub from: String,
    pub to: Option<String>,
    pub summary: String,
}

impl ChannelEntry {
    pub fn new(from: impl Into<String>, to: Option<String>, summary: impl AsRef<str>) -> Self {
        Self {
            at: Utc::now(),
            from: from.into(),
            to,
            summary: truncate(summary.as_ref(), 60),
        }
    }
}

fn truncate(value: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut used = 0;
    value
        .chars()
        .take_while(|c| {
            let next = used + c.width().unwrap_or(0);
            if next <= width {
                used = next;
                true
            } else {
                false
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_summary_truncates_unicode_safely() {
        let entry = ChannelEntry::new("you", None, "á".repeat(61));
        assert_eq!(entry.summary.chars().count(), 60);
    }

    #[test]
    fn node_without_session_group_remains_deserializable() {
        let node: Node = serde_json::from_str(
            r#"{
                "name":"plan",
                "agent":"claude",
                "role":"planner",
                "writes":"plan.md",
                "status":"Pending",
                "session_id":null,
                "duration":null,
                "attempts":0
            }"#,
        )
        .unwrap();

        assert_eq!(node.session_group, None);
    }

    fn run() -> Run {
        Run {
            id: "001".into(),
            title: None,
            project: PathBuf::from("/tmp/project"),
            spec: None,
            nodes: Vec::new(),
            cursor: 0,
            channel: Vec::new(),
            created_at: Utc::now(),
        }
    }

    fn node(name: &str, agent: &str, group: Option<&str>) -> Node {
        Node {
            name: name.into(),
            agent: agent.into(),
            role: "role".into(),
            writes: format!("{name}.md"),
            status: NodeStatus::Pending,
            session_id: None,
            session_group: group.map(Into::into),
            duration: None,
            attempts: 0,
            command: None,
            skip_if_no_python_changes: false,
            model: None,
        }
    }

    /// plan, critique, implement, review, and a command step, as in the default workflow.
    fn workflow_run() -> Run {
        let mut run = run();
        let mut diagram = node("diagram", "shell", None);
        diagram.command = Some(vec!["miau".into()]);
        run.nodes = vec![
            node("plan", "claude", Some("delivery")),
            node("critique", "codex", Some("assurance")),
            node("implement", "claude", Some("delivery")),
            node("review", "codex", Some("assurance")),
            diagram,
        ];
        run
    }

    #[test]
    fn step_in_a_session_group_continues_the_newest_earlier_step_of_its_agent() {
        let run = workflow_run();
        assert_eq!(run.session_source(0), None);
        assert_eq!(run.session_source(2), Some(0));
        assert_eq!(run.session_source(3), Some(1));
        assert_eq!(run.session_source(4), None);
    }

    #[test]
    fn fresh_session_takes_the_step_out_of_its_group() {
        let mut run = workflow_run();
        run.continue_session(2, None).unwrap();
        assert_eq!(run.nodes[2].session_group, None);
        assert_eq!(run.session_source(2), None);
    }

    #[test]
    fn step_can_continue_an_earlier_step_of_the_same_agent_without_a_group() {
        let mut run = workflow_run();
        run.continue_session(2, None).unwrap();
        run.continue_session(0, None).unwrap();
        assert_eq!(run.session_choices(2), [0]);
        run.continue_session(2, Some(0)).unwrap();
        assert_eq!(run.session_source(2), Some(0));
    }

    #[test]
    fn new_group_name_does_not_join_an_unrelated_group() {
        let mut run = workflow_run();
        run.nodes[0].session_group = None;
        run.nodes[3].session_group = Some("plan".into());
        run.nodes[2].session_group = None;
        run.continue_session(2, Some(0)).unwrap();
        assert_eq!(run.nodes[0].session_group.as_deref(), Some("plan-2"));
        assert_eq!(run.session_source(2), Some(0));
        assert_eq!(run.nodes[3].session_group.as_deref(), Some("plan"));
    }

    #[test]
    fn session_choices_offer_each_earlier_session_of_the_same_agent_once() {
        let mut run = workflow_run();
        run.nodes.push(node("polish", "claude", None));
        assert_eq!(run.session_choices(5), [2]);
        run.continue_session(2, None).unwrap();
        assert_eq!(run.session_choices(5), [0, 2]);
        assert_eq!(
            run.continue_session(5, Some(1)),
            Err(StepChangeError::Session)
        );
    }

    #[test]
    fn new_agent_starts_a_fresh_session_with_its_configured_model() {
        let mut run = workflow_run();
        run.choose_step_model(2, "claude-fable-5-2", Some("claude-opus-5-5"))
            .unwrap();
        run.choose_step_agent(2, "codex").unwrap();
        assert_eq!(run.nodes[2].agent, "codex");
        assert_eq!(run.nodes[2].model, None);
        assert_eq!(run.session_source(2), None);
    }

    #[test]
    fn started_step_keeps_its_agent_and_session_but_accepts_a_model() {
        let mut run = workflow_run();
        run.nodes[0].attempts = 1;
        run.nodes[0].status = NodeStatus::Done;
        assert_eq!(
            run.choose_step_agent(0, "codex"),
            Err(StepChangeError::Started)
        );
        assert_eq!(run.continue_session(0, None), Err(StepChangeError::Started));
        run.choose_step_model(0, "claude-fable-5-2", None).unwrap();
        assert_eq!(run.nodes[0].model.as_deref(), Some("claude-fable-5-2"));
    }

    #[test]
    fn command_step_has_no_agent_model_or_session() {
        let mut run = workflow_run();
        assert_eq!(
            run.choose_step_model(4, "model", None),
            Err(StepChangeError::Command)
        );
        assert_eq!(
            run.choose_step_agent(4, "claude"),
            Err(StepChangeError::Command)
        );
        assert_eq!(run.continue_session(4, None), Err(StepChangeError::Command));
        assert_eq!(
            run.choose_step_model(9, "model", None),
            Err(StepChangeError::NoStep)
        );
    }

    #[test]
    fn blank_or_configured_model_clears_the_step_model() {
        let mut run = workflow_run();
        run.choose_step_model(0, "  claude-fable-5-2 ", Some("claude-opus-5-5"))
            .unwrap();
        assert_eq!(run.nodes[0].model.as_deref(), Some("claude-fable-5-2"));
        run.choose_step_model(0, "claude-opus-5-5", Some("claude-opus-5-5"))
            .unwrap();
        assert_eq!(run.nodes[0].model, None);
        run.choose_step_model(0, "x", None).unwrap();
        run.choose_step_model(0, " ", None).unwrap();
        assert_eq!(run.nodes[0].model, None);
    }

    #[test]
    fn node_without_model_remains_deserializable() {
        let mut value = serde_json::to_value(node("plan", "claude", None)).unwrap();
        assert!(value.get("model").is_none());
        value.as_object_mut().unwrap().remove("model");
        let node: Node = serde_json::from_value(value).unwrap();
        assert_eq!(node.model, None);
    }

    #[test]
    fn initial_prompt_names_an_untitled_run_from_its_first_nonblank_line() {
        let mut run = run();
        run.name_from_prompt("\n  # Add CSV export  \nwith headers");
        assert_eq!(run.title.as_deref(), Some("Add CSV export"));
        run.name_from_prompt("Later revision");
        assert_eq!(run.title.as_deref(), Some("Add CSV export"));
    }

    #[test]
    fn prompt_title_is_truncated_by_display_width() {
        let mut run = run();
        run.name_from_prompt(&"界".repeat(60));
        assert_eq!(run.title, Some("界".repeat(40)));
        let mut blank = super::tests::run();
        blank.name_from_prompt("  \n ");
        assert_eq!(blank.title, None);
    }

    #[test]
    fn renaming_trims_the_title_and_blank_clears_it() {
        let mut run = run();
        run.rename("  Fix login  ");
        assert_eq!(run.title.as_deref(), Some("Fix login"));
        run.rename("   ");
        assert_eq!(run.title, None);
    }

    #[test]
    fn run_without_title_remains_deserializable() {
        let mut value = serde_json::to_value(run()).unwrap();
        value.as_object_mut().unwrap().remove("title");
        let run: Run = serde_json::from_value(value).unwrap();
        assert_eq!(run.title, None);
    }
}
