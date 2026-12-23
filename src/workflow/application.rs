//! Workflow use cases and prompt assembly.

pub mod decisions;

use crate::{
    execution::domain::{Event, EventKind},
    runs::{
        application::{ArtifactRepository, RepositoryError, RunRepository, TextRepository},
        domain::{ChannelEntry, Decision, NodeStatus, Run},
    },
    workflow::domain::WorkingTreeChange,
};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use thiserror::Error;

const MINIMAL_IMPLEMENTATION_GUIDANCE: &str =
    "Look for the minimal implementation needed to achieve the goal.";
const CRITIQUE_SCOPE_GUIDANCE: &str =
    "Judge the plan against the minimal implementation that achieves the goal.";

pub trait WorkingTreeRepository {
    fn changes(&self, project: &Path) -> io::Result<Vec<WorkingTreeChange>>;

    fn diff(&self, project: &Path, change: &WorkingTreeChange) -> io::Result<String>;
}

#[derive(Debug, Error)]
pub enum OrchestratorError {
    #[error(transparent)]
    Repository(#[from] RepositoryError),
    #[error("run has no current node")]
    NoCurrentNode,
    #[error("decision is invalid while node is {0:?}")]
    InvalidDecision(NodeStatus),
    #[error("run has no previous node")]
    NoPreviousNode,
    #[error("workflow node {0} does not exist")]
    InvalidNodeIndex(usize),
    #[error("node cannot be revisited while it is {0:?}")]
    InvalidRevisit(NodeStatus),
    #[error("a running node must be stopped before another node can be revisited")]
    RunIsActive,
}

pub struct Orchestrator<R> {
    repository: R,
    roles_dir: PathBuf,
}

impl<R: RunRepository + ArtifactRepository + TextRepository> Orchestrator<R> {
    pub fn new(repository: R, roles_dir: impl Into<PathBuf>) -> Self {
        Self {
            repository,
            roles_dir: roles_dir.into(),
        }
    }

    pub fn assemble_prompt(
        &self,
        run: &Run,
        note: Option<&str>,
    ) -> Result<String, OrchestratorError> {
        let node = run.current().ok_or(OrchestratorError::NoCurrentNode)?;
        let role_path = self.roles_dir.join(format!("{}.md", node.role));
        let mut role = self.repository.read_text(&role_path)?;
        let guidance = match node.name.as_str() {
            "plan" => Some(MINIMAL_IMPLEMENTATION_GUIDANCE),
            "critique" => Some(CRITIQUE_SCOPE_GUIDANCE),
            _ => None,
        };
        if let Some(guidance) = guidance {
            role.push_str("\n\n");
            role.push_str(guidance);
        }
        let spec = self.spec_section(run)?;
        let evaluation = run
            .rework
            .return_to
            .unwrap_or_else(|| run.cursor.saturating_add(1));
        let feedback = run
            .current()
            .filter(|node| node.attempts > 0)
            .and_then(|_| {
                run.nodes
                    .get(evaluation)
                    .filter(|node| node.status == NodeStatus::Done)
            });
        let mut inputs = Vec::new();
        if node.attempts > 1 || node.status == NodeStatus::Done {
            let path = self.repository.path(&run.id, &node.writes)?;
            inputs.push(format!(
                "- Current artifact to revise (if present; a failed attempt may have no artifact): {}",
                path.display()
            ));
        }
        for (step, upstream) in run.nodes.iter().enumerate().take(run.cursor) {
            if upstream.status == NodeStatus::Done {
                let path = self.repository.path(&run.id, &upstream.writes)?;
                let outdated = if run.is_outdated(step) {
                    " (validated before the last rework; the code changed after it)"
                } else {
                    ""
                };
                inputs.push(format!("- {}{outdated}: {}", upstream.name, path.display()));
            }
        }
        if let Some(feedback) = feedback {
            let path = self.repository.path(&run.id, &feedback.writes)?;
            inputs.push(format!(
                "- Revision feedback (not approval): {}",
                path.display()
            ));
        }
        let input = if inputs.is_empty() {
            "(none)".to_owned()
        } else {
            inputs.join("\n")
        };
        let contract = include_str!("artifact-contract.md");
        Ok(format!(
            "# Task\n{role}\n\n# Spec\n{spec}\n\n# Upstream artifacts\n{input}\n\nRead the current files from disk, even in a resumed session. Read the plan and acceptance cases before implementation or review, plus relevant critique or revision feedback. Resolve supporting references selectively; do not rediscover or copy entire reports. If a required artifact is missing, report it instead of guessing.\n\n# Human note\n{}\n\n# Working directory\n{}\n\n# Output contract\n{contract}",
            note.unwrap_or("(none)"),
            run.project.display()
        ))
    }

    fn spec_section(&self, run: &Run) -> Result<String, OrchestratorError> {
        let Some(path) = &run.spec else {
            return Ok("(none)".to_owned());
        };
        let absolute = if path.is_absolute() {
            path.clone()
        } else {
            run.project.join(path)
        };
        let text = self.repository.read_text(&absolute)?;
        let line_count = text.lines().count();
        if line_count < 200 {
            Ok(format!("{}\n{text}", absolute.display()))
        } else {
            Ok(absolute.display().to_string())
        }
    }

    pub fn begin(&self, run: &mut Run) -> Result<(), OrchestratorError> {
        let (agent, name) = {
            let node = run.current_mut().ok_or(OrchestratorError::NoCurrentNode)?;
            node.status = NodeStatus::Running;
            node.attempts += 1;
            (node.agent.clone(), node.name.clone())
        };
        let cursor = run.cursor;
        run.rework.outdated.retain(|&step| step != cursor);
        run.channel.push(ChannelEntry::new(
            "you",
            Some(agent),
            format!("started {name}"),
        ));
        self.repository.save(run)?;
        Ok(())
    }

    pub fn session_for_current<'a>(&self, run: &'a Run) -> Option<&'a str> {
        let current = run.current()?;
        current.session_id.as_deref().or_else(|| {
            let group = current
                .session_group
                .as_deref()
                .filter(|group| !group.is_empty())?;
            run.nodes[..run.cursor].iter().rev().find_map(|node| {
                (node.agent == current.agent && node.session_group.as_deref() == Some(group))
                    .then_some(node.session_id.as_deref())
                    .flatten()
            })
        })
    }

    pub fn apply_event(
        &self,
        run: &mut Run,
        event: &Event,
        elapsed: Duration,
    ) -> Result<(), OrchestratorError> {
        let run_id = run.id.clone();
        let mut channel_entry = None;
        let node = run.current_mut().ok_or(OrchestratorError::NoCurrentNode)?;
        match &event.kind {
            EventKind::SessionStarted { id } => node.session_id = Some(id.clone()),
            EventKind::Done { text, session_id } => {
                node.writes = self
                    .repository
                    .write_versioned(&run_id, &node.writes, text)?;
                node.status = NodeStatus::Done;
                node.duration = Some(elapsed);
                if session_id.is_some() {
                    node.session_id.clone_from(session_id);
                }
                channel_entry = Some(ChannelEntry::new(
                    &event.agent,
                    Some("you".into()),
                    format!("{} ready for decision", node.name),
                ));
            }
            EventKind::Failed { message } => {
                node.status = NodeStatus::Failed;
                node.duration = Some(elapsed);
                channel_entry = Some(ChannelEntry::new(
                    &event.agent,
                    Some("you".into()),
                    format!("failed: {message}"),
                ));
            }
            _ => {}
        }
        if let Some(entry) = channel_entry {
            run.channel.push(entry);
        }
        self.repository.save(run)?;
        Ok(())
    }

    pub fn decide(
        &self,
        run: &mut Run,
        decision: Decision,
    ) -> Result<Option<String>, OrchestratorError> {
        let status = run
            .current()
            .ok_or(OrchestratorError::NoCurrentNode)?
            .status;
        if !matches!(status, NodeStatus::Done | NodeStatus::Failed) {
            return Err(OrchestratorError::InvalidDecision(status));
        }
        let result = match decision {
            Decision::Approve => {
                run.channel.push(ChannelEntry::new("you", None, "approved"));
                if !run.resume_at_return_point() {
                    run.cursor = (run.cursor + 1).min(run.nodes.len());
                }
                while run
                    .current()
                    .is_some_and(|node| node.status == NodeStatus::Skipped)
                {
                    run.cursor += 1;
                }
                if let Some(node) = run.current_mut()
                    && node.status == NodeStatus::Done
                {
                    node.status = NodeStatus::Pending;
                }
                None
            }
            Decision::Skip => {
                run.rework.return_to = None;
                if let Some(node) = run.current_mut() {
                    node.status = NodeStatus::Skipped;
                }
                run.cursor = (run.cursor + 1).min(run.nodes.len());
                None
            }
            Decision::Revise { note } => {
                self.repository.write_versioned(
                    &run.id,
                    &format!("feedback-{}.md", run.cursor),
                    &note,
                )?;
                if let Some(node) = run.current_mut() {
                    node.status = NodeStatus::Pending;
                }
                run.channel
                    .push(ChannelEntry::new("you", None, format!("revision: {note}")));
                Some(note)
            }
            Decision::ReturnToPrevious => {
                if status != NodeStatus::Done {
                    return Err(OrchestratorError::InvalidDecision(status));
                }
                let previous = run
                    .cursor
                    .checked_sub(1)
                    .ok_or(OrchestratorError::NoPreviousNode)?;
                let from = run
                    .current()
                    .ok_or(OrchestratorError::NoCurrentNode)?
                    .name
                    .clone();
                let to = run
                    .nodes
                    .get_mut(previous)
                    .ok_or(OrchestratorError::NoPreviousNode)?;
                to.status = NodeStatus::Pending;
                let to = to.name.clone();
                run.cursor = previous;
                run.rework.return_to = None;
                run.channel.push(ChannelEntry::new(
                    "you",
                    None,
                    format!("returned {from} to {to}"),
                ));
                None
            }
            Decision::Edit => {
                let node = run.current().ok_or(OrchestratorError::NoCurrentNode)?;
                self.repository.snapshot(&run.id, &node.writes)?;
                run.channel.push(ChannelEntry::new(
                    "you",
                    None,
                    format!("editing {}", node.writes),
                ));
                None
            }
        };
        self.repository.save(run)?;
        Ok(result)
    }

    pub fn revisit(
        &self,
        run: &mut Run,
        target: usize,
        note: String,
    ) -> Result<String, OrchestratorError> {
        if run
            .nodes
            .iter()
            .any(|node| node.status == NodeStatus::Running)
        {
            return Err(OrchestratorError::RunIsActive);
        }
        let node = run
            .nodes
            .get_mut(target)
            .ok_or(OrchestratorError::InvalidNodeIndex(target))?;
        if !matches!(node.status, NodeStatus::Done | NodeStatus::Failed) {
            return Err(OrchestratorError::InvalidRevisit(node.status));
        }
        self.repository
            .write_versioned(&run.id, &format!("feedback-{target}.md"), &note)?;
        let name = node.name.clone();
        let return_to = run
            .evaluation_of(target)
            .filter(|&evaluation| evaluation > target + 1);
        let node = &mut run.nodes[target];
        let agent = node.agent.clone();
        node.status = NodeStatus::Pending;
        run.cursor = target;
        run.rework.return_to = return_to;
        run.channel.push(ChannelEntry::new(
            "you",
            Some(agent),
            format!("revision for {name}: {note}"),
        ));
        self.repository.save(run)?;
        Ok(note)
    }

    pub fn finish(&self, run: &mut Run) -> Result<(), OrchestratorError> {
        if run
            .nodes
            .iter()
            .any(|node| node.status == NodeStatus::Running)
        {
            return Err(OrchestratorError::RunIsActive);
        }
        for node in &mut run.nodes {
            if !matches!(node.status, NodeStatus::Done | NodeStatus::Skipped) {
                node.status = NodeStatus::Skipped;
            }
        }
        run.cursor = run.nodes.len();
        run.rework.return_to = None;
        run.channel
            .push(ChannelEntry::new("you", None, "run finished by operator"));
        self.repository.save(run)?;
        Ok(())
    }

    pub fn repository(&self) -> &R {
        &self.repository
    }
}

pub fn is_critic_role(path: &Path) -> bool {
    path.file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.contains("critic"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runs::{domain::Node, infrastructure::FileRepository};
    use chrono::Utc;
    use std::fs;
    fn fixture(root: &Path) -> Run {
        Run {
            id: "001".into(),
            title: None,
            project: root.into(),
            spec: None,
            cursor: 1,
            channel: vec![],
            created_at: Utc::now(),
            rework: Default::default(),
            nodes: vec![
                Node {
                    name: "plan".into(),
                    agent: "claude".into(),
                    role: "planner".into(),
                    writes: "plan.md".into(),
                    status: NodeStatus::Done,
                    session_id: None,
                    session_group: None,
                    duration: None,
                    attempts: 1,
                    command: None,
                    skip_if_no_python_changes: false,
                    model: None,
                    effort: None,
                },
                Node {
                    name: "critique".into(),
                    agent: "codex".into(),
                    role: "critic".into(),
                    writes: "critique.md".into(),
                    status: NodeStatus::Pending,
                    session_id: None,
                    session_group: None,
                    duration: None,
                    attempts: 0,
                    command: None,
                    skip_if_no_python_changes: false,
                    model: None,
                    effort: None,
                },
            ],
        }
    }
    #[test]
    fn revision_preserves_full_feedback_and_references_current_artifact() {
        let root = std::env::temp_dir().join(format!("miau-human-feedback-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/planner.md"), "Plan the work.").unwrap();
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.cursor = 0;
        let orchestrator = Orchestrator::new(repo, root.join("roles"));
        let note = "Keep this complete human instruction, including the final requirement.\nUse Unicode: 界.";
        orchestrator
            .decide(&mut run, Decision::Revise { note: note.into() })
            .unwrap();
        assert_eq!(
            orchestrator
                .repository()
                .read(&run.id, "feedback-0.md")
                .unwrap(),
            note
        );
        orchestrator.begin(&mut run).unwrap();
        let prompt = orchestrator.assemble_prompt(&run, Some(note)).unwrap();
        assert!(prompt.contains("Current artifact to revise"));
        assert!(prompt.contains("plan.md"));
        assert!(prompt.contains(note));
        run.nodes[0].status = NodeStatus::Done;
        orchestrator
            .revisit(&mut run, 0, "Second request".into())
            .unwrap();
        assert_eq!(
            orchestrator
                .repository()
                .read(&run.id, "feedback-0_v2.md")
                .unwrap(),
            "Second request"
        );
        assert_eq!(
            orchestrator
                .repository()
                .read(&run.id, "feedback-0.md")
                .unwrap(),
            note
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn prompt_references_canonical_artifact_without_embedding_report() {
        let root = std::env::temp_dir().join(format!("miau-prompt-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/critic.md"), "Find risks; do not decide.").unwrap();
        let repo = FileRepository::new(root.join("runs"));
        repo.write("001", "plan.md", "edited on disk").unwrap();
        let prompt = Orchestrator::new(repo, root.join("roles"))
            .assemble_prompt(&fixture(&root), Some("focus on data"))
            .unwrap();
        assert!(!prompt.contains("edited on disk"));
        assert!(prompt.contains("runs/001/plan.md"));
        assert!(prompt.contains("Read the current files from disk"));
        assert!(prompt.contains("focus on data"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn every_role_and_agent_receives_the_decision_contract_on_each_attempt() {
        let root =
            std::env::temp_dir().join(format!("miau-decision-prompts-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        let roles = [
            ("planner", include_str!("../../roles/planner.md")),
            ("critic", include_str!("../../roles/critic.md")),
            ("implementer", include_str!("../../roles/implementer.md")),
            ("reviewer", include_str!("../../roles/reviewer.md")),
            ("custom", "Perform a custom task."),
        ];
        let orchestrator =
            Orchestrator::new(FileRepository::new(root.join("runs")), root.join("roles"));
        for (role, instructions) in roles {
            fs::write(root.join(format!("roles/{role}.md")), instructions).unwrap();
            for agent in ["claude", "codex"] {
                for attempts in [1, 2] {
                    let mut run = fixture(&root);
                    let node = &mut run.nodes[1];
                    node.role = role.into();
                    node.agent = agent.into();
                    node.attempts = attempts;
                    node.session_id = (attempts > 1).then(|| "existing-session".into());
                    let prompt = orchestrator.assemble_prompt(&run, None).unwrap();
                    assert!(prompt.contains(instructions));
                    assert!(prompt.contains(
                        "Always develop on the current branch. Do not create or switch branches unless the human explicitly requests it."
                    ));
                    assert!(prompt.ends_with(include_str!("artifact-contract.md")));
                    assert!(
                        prompt
                            .contains("Run commands in the foreground and wait for them to finish"),
                        "{role}/{agent}: missing foreground command rule"
                    );
                    assert!(
                        prompt.contains("miau ask -- <command> [arguments...]"),
                        "{role}/{agent}: missing operator request rule"
                    );
                    assert!(
                        prompt.contains("Use the `run` form"),
                        "{role}/{agent}: missing package script rule"
                    );
                    for section in [
                        "## Objective",
                        "## Scope",
                        "## Behavior",
                        "## Tests",
                        "## Assumptions",
                        "## References",
                        "## Implemented plan",
                    ] {
                        assert!(
                            prompt.contains(section),
                            "{role}/{agent}: missing {section}"
                        );
                    }
                    assert!(!prompt.contains("aim for 24 short lines"));
                    let feature_template = prompt
                        .split_once("Feature document template (planning and implementation):\n\n```markdown\n")
                        .and_then(|(_, rest)| rest.split_once("\n```"))
                        .map(|(template, _)| template)
                        .expect("every role needs a complete feature document template");
                    let mut remaining = feature_template;
                    for heading in [
                        "# Review",
                        "## Objective",
                        "## Scope",
                        "## Behavior",
                        "## Tests",
                        "### Unit tests",
                        "### Integration tests",
                        "### E2E tests",
                        "## Assumptions",
                        "## References",
                        "# Handoff",
                    ] {
                        remaining = remaining
                            .split_once(heading)
                            .unwrap_or_else(|| {
                                panic!("{role}/{agent}: missing or unordered {heading}")
                            })
                            .1;
                    }
                    assert!(
                        prompt.contains("On every revision, return the complete updated document")
                    );
                    let example = prompt
                        .split_once("```markdown\n")
                        .and_then(|(_, rest)| rest.split_once("\n```"))
                        .map(|(example, _)| example)
                        .expect("every prompt needs an executable decision-format example");
                    let questions = decisions::parse(example).unwrap();
                    assert_eq!(questions.len(), 1, "{role}/{agent}/attempt {attempts}");
                    assert_eq!(questions[0].id, "D1");
                    assert!(questions[0].question.contains("Recommendation:"));
                    assert!(prompt.contains("native question tools"));
                }
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn assessment_prompts_require_impact_and_likelihood_on_initial_and_resumed_attempts() {
        let root =
            std::env::temp_dir().join(format!("miau-assessment-prompts-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/custom.md"), "Assess the changes.").unwrap();
        let orchestrator =
            Orchestrator::new(FileRepository::new(root.join("runs")), root.join("roles"));
        for step in ["critique", "review"] {
            for attempts in [1, 2] {
                let mut run = fixture(&root);
                let node = &mut run.nodes[1];
                node.name = step.into();
                node.role = "custom".into();
                node.attempts = attempts;
                node.session_id = (attempts > 1).then(|| "existing-session".into());
                let prompt = orchestrator.assemble_prompt(&run, None).unwrap();
                for requirement in [
                    "Severity: critical, high, medium, or low",
                    "Likelihood: high, medium, low, or unknown",
                    "Trigger conditions:",
                    "Evidence:",
                    "Do not confuse likelihood with confidence",
                    "Do not invent numerical probabilities",
                    "Consider severity and likelihood together",
                ] {
                    assert!(
                        prompt.contains(requirement),
                        "{step}/attempt {attempts}: missing {requirement}"
                    );
                }
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn plan_prompt_requests_the_minimal_implementation_for_the_goal() {
        let root = std::env::temp_dir().join(format!("miau-plan-prompt-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/planner.md"), "Produce a plan.").unwrap();
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.cursor = 0;

        let prompt = Orchestrator::new(repo, root.join("roles"))
            .assemble_prompt(&run, None)
            .unwrap();

        assert!(prompt.contains("Look for the minimal implementation needed to achieve the goal."));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn critique_prompt_bounds_findings_to_the_goal_on_initial_and_resumed_attempts() {
        let root =
            std::env::temp_dir().join(format!("miau-critique-prompt-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/critic.md"), "Critique the plan.").unwrap();
        let orchestrator =
            Orchestrator::new(FileRepository::new(root.join("runs")), root.join("roles"));

        for attempts in [1, 2] {
            let mut run = fixture(&root);
            run.nodes[1].attempts = attempts;
            let prompt = orchestrator.assemble_prompt(&run, None).unwrap();
            for requirement in [
                "Judge the plan against the minimal implementation that achieves the goal.",
                "When you critique a plan (not when you review an implementation)",
                "Report a finding only when all of these are true",
                "Usually leave out the items below.",
                "A small problem that meets these conditions is a valid finding.",
                "No findings is a valid and useful result",
                "When you critique a revised plan",
            ] {
                assert!(
                    prompt.contains(requirement),
                    "attempt {attempts}: missing {requirement}"
                );
            }
            assert!(!prompt.contains(MINIMAL_IMPLEMENTATION_GUIDANCE));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn current_node_reuses_the_latest_session_in_its_group() {
        let root = std::env::temp_dir().join(format!("miau-session-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[0].agent = "codex".into();
        run.nodes[0].session_group = Some("delivery".into());
        run.nodes[0].session_id = Some("thread-1".into());
        run.nodes[1].session_group = Some("delivery".into());

        let session = Orchestrator::new(repo, root.join("roles")).session_for_current(&run);

        assert_eq!(session, Some("thread-1"));
    }

    #[test]
    fn current_node_does_not_reuse_a_group_from_another_agent() {
        let root = std::env::temp_dir().join(format!("miau-session-agent-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[0].session_group = Some("delivery".into());
        run.nodes[0].session_id = Some("session-1".into());
        run.nodes[1].session_group = Some("delivery".into());

        let session = Orchestrator::new(repo, root.join("roles")).session_for_current(&run);

        assert_eq!(session, None);
    }

    #[test]
    fn completed_rerun_versions_the_artifact_and_keeps_the_previous_result() {
        let root = std::env::temp_dir().join(format!("miau-versioned-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        repo.write("001", "plan.md", "first plan").unwrap();
        let mut run = fixture(&root);
        run.cursor = 0;
        run.nodes[0].status = NodeStatus::Running;
        run.nodes[0].attempts = 2;
        let orchestrator = Orchestrator::new(repo, root.join("roles"));

        orchestrator
            .apply_event(
                &mut run,
                &Event::now(
                    "claude",
                    EventKind::Done {
                        text: "second plan".into(),
                        session_id: None,
                    },
                ),
                Duration::from_secs(1),
            )
            .unwrap();

        assert_eq!(
            (
                orchestrator.repository().read("001", "plan.md").unwrap(),
                orchestrator.repository().read("001", "plan_v2.md").unwrap(),
                run.nodes[0].writes.as_str(),
            ),
            ("first plan".into(), "second plan".into(), "plan_v2.md")
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn returning_to_previous_node_marks_it_pending_without_discarding_current_result() {
        let root = std::env::temp_dir().join(format!("miau-return-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[1].status = NodeStatus::Done;

        Orchestrator::new(repo, root.join("roles"))
            .decide(&mut run, Decision::ReturnToPrevious)
            .unwrap();

        assert_eq!(
            (run.cursor, run.nodes[0].status, run.nodes[1].status),
            (0, NodeStatus::Pending, NodeStatus::Done)
        );
        let _ = fs::remove_dir_all(root);
    }

    /// plan, implement, and two reviews; the architecture review waits for a decision.
    fn reviewed(root: &Path) -> Run {
        let mut run = fixture(root);
        let template = run.nodes[0].clone();
        run.nodes = [
            ("plan", "planner"),
            ("implement", "implementer"),
            ("review-functionality", "functional-reviewer"),
            ("review-architecture", "architecture-reviewer"),
        ]
        .into_iter()
        .map(|(name, role)| Node {
            name: name.into(),
            role: role.into(),
            writes: format!("{name}.md"),
            ..template.clone()
        })
        .collect();
        run.cursor = 3;
        run
    }

    #[test]
    fn approved_rework_returns_to_the_review_that_caused_it() {
        let root = std::env::temp_dir().join(format!("miau-rework-{}", std::process::id()));
        let orchestrator =
            Orchestrator::new(FileRepository::new(root.join("runs")), root.join("roles"));
        let mut run = reviewed(&root);

        orchestrator
            .revisit(&mut run, 1, "Move the rule into the domain.".into())
            .unwrap();
        run.nodes[1].status = NodeStatus::Done;
        orchestrator.decide(&mut run, Decision::Approve).unwrap();

        assert_eq!(
            (run.cursor, run.nodes[2].status, run.nodes[3].status),
            (3, NodeStatus::Done, NodeStatus::Pending)
        );
        assert!(run.is_outdated(2));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rework_prompt_gives_the_review_that_caused_it_as_feedback() {
        let root = std::env::temp_dir().join(format!("miau-rework-prompt-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/implementer.md"), "Implement.").unwrap();
        let orchestrator =
            Orchestrator::new(FileRepository::new(root.join("runs")), root.join("roles"));
        let mut run = reviewed(&root);

        orchestrator
            .revisit(&mut run, 1, "Fix the findings.".into())
            .unwrap();
        orchestrator.begin(&mut run).unwrap();
        let prompt = orchestrator.assemble_prompt(&run, None).unwrap();

        let feedback = prompt
            .lines()
            .find(|line| line.contains("Revision feedback"))
            .unwrap_or_default();
        assert!(feedback.contains("review-architecture.md"), "{feedback}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn review_after_a_rework_sees_which_earlier_review_is_outdated() {
        let root =
            std::env::temp_dir().join(format!("miau-rework-outdated-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/architecture-reviewer.md"), "Review.").unwrap();
        let orchestrator =
            Orchestrator::new(FileRepository::new(root.join("runs")), root.join("roles"));
        let mut run = reviewed(&root);
        orchestrator.revisit(&mut run, 1, "Fix.".into()).unwrap();
        run.nodes[1].status = NodeStatus::Done;
        orchestrator.decide(&mut run, Decision::Approve).unwrap();

        orchestrator.begin(&mut run).unwrap();
        let prompt = orchestrator.assemble_prompt(&run, None).unwrap();

        assert!(
            prompt
                .lines()
                .any(|line| line.starts_with("- review-functionality")
                    && line.contains("before the last rework"))
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rerun_of_an_outdated_review_makes_it_current_again() {
        let root = std::env::temp_dir().join(format!("miau-rework-rerun-{}", std::process::id()));
        let orchestrator =
            Orchestrator::new(FileRepository::new(root.join("runs")), root.join("roles"));
        let mut run = reviewed(&root);
        run.rework.outdated = vec![2];

        orchestrator
            .revisit(&mut run, 2, "Check again after the rework.".into())
            .unwrap();
        orchestrator.begin(&mut run).unwrap();

        assert!(!run.is_outdated(2));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rework_of_a_step_with_other_work_after_it_continues_in_order() {
        let root = std::env::temp_dir().join(format!("miau-rework-order-{}", std::process::id()));
        let orchestrator =
            Orchestrator::new(FileRepository::new(root.join("runs")), root.join("roles"));
        let mut run = reviewed(&root);

        orchestrator
            .revisit(&mut run, 0, "Change the plan.".into())
            .unwrap();
        run.nodes[0].status = NodeStatus::Done;
        orchestrator.decide(&mut run, Decision::Approve).unwrap();

        assert_eq!((run.cursor, run.nodes[1].status), (1, NodeStatus::Pending));
        assert!(!run.is_outdated(2));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn approving_plan_returned_from_critique_requeues_critique() {
        let root = std::env::temp_dir().join(format!("miau-forward-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[1].status = NodeStatus::Done;
        run.nodes.push(Node {
            name: "implement".into(),
            agent: "codex".into(),
            role: "implementer".into(),
            writes: "implementation.md".into(),
            status: NodeStatus::Pending,
            session_id: None,
            session_group: None,
            duration: None,
            attempts: 0,
            command: None,
            skip_if_no_python_changes: false,
            model: None,
            effort: None,
        });
        let orchestrator = Orchestrator::new(repo, root.join("roles"));
        orchestrator
            .decide(&mut run, Decision::ReturnToPrevious)
            .unwrap();
        run.nodes[0].status = NodeStatus::Done;

        orchestrator.decide(&mut run, Decision::Approve).unwrap();

        assert_eq!((run.cursor, run.nodes[1].status), (1, NodeStatus::Pending));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn revisited_node_prompt_references_following_completed_feedback() {
        let root = std::env::temp_dir().join(format!("miau-feedback-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/planner.md"), "Revise the plan.").unwrap();
        let repo = FileRepository::new(root.join("runs"));
        repo.write("001", "critique.md", "canonical critique")
            .unwrap();
        let mut run = fixture(&root);
        run.cursor = 0;
        run.nodes[0].status = NodeStatus::Pending;
        run.nodes[0].attempts = 1;
        run.nodes[1].status = NodeStatus::Done;

        let prompt = Orchestrator::new(repo, root.join("roles"))
            .assemble_prompt(&run, None)
            .unwrap();

        assert!(!prompt.contains("canonical critique"));
        assert!(prompt.contains("Revision feedback"));
        assert!(prompt.contains("runs/001/critique.md"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn implementation_prompt_keeps_versioned_plan_reference_beyond_critique() {
        let root = std::env::temp_dir().join(format!("miau-handoff-{}", std::process::id()));
        fs::create_dir_all(root.join("roles")).unwrap();
        fs::write(root.join("roles/implementer.md"), "Implement.").unwrap();
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[0].writes = "plan_v2.md".into();
        run.nodes[1].status = NodeStatus::Done;
        let mut implement = run.nodes[1].clone();
        implement.name = "implement".into();
        implement.role = "implementer".into();
        implement.writes = "implementation.md".into();
        implement.status = NodeStatus::Pending;
        run.nodes.push(implement);
        run.cursor = 2;

        let prompt = Orchestrator::new(repo, root.join("roles"))
            .assemble_prompt(&run, None)
            .unwrap();

        assert!(prompt.contains("runs/001/plan_v2.md"));
        assert!(prompt.contains("runs/001/critique.md"));
        assert!(!prompt.contains("runs/001/implementation.md"));
        assert!(prompt.contains("# Review") && prompt.contains("# Handoff"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn revisit_requeues_the_selected_completed_node_without_discarding_later_results() {
        let root = std::env::temp_dir().join(format!("miau-revisit-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[1].status = NodeStatus::Done;

        let note = Orchestrator::new(repo, root.join("roles"))
            .revisit(&mut run, 0, "consider retries".into())
            .unwrap();

        assert_eq!(
            (run.cursor, run.nodes[0].status, run.nodes[1].status, note),
            (
                0,
                NodeStatus::Pending,
                NodeStatus::Done,
                "consider retries".into()
            )
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn revisit_rejects_switching_away_from_a_running_node() {
        let root = std::env::temp_dir().join(format!("miau-active-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[1].status = NodeStatus::Running;

        let error = Orchestrator::new(repo, root.join("roles"))
            .revisit(&mut run, 0, "wait".into())
            .unwrap_err();

        assert!(matches!(error, OrchestratorError::RunIsActive));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn finish_marks_unfinished_nodes_skipped_and_completes_the_run() {
        let root = std::env::temp_dir().join(format!("miau-finish-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[1].status = NodeStatus::Failed;
        run.nodes.push(Node {
            name: "implement".into(),
            agent: "codex".into(),
            role: "implementer".into(),
            writes: "implementation.md".into(),
            status: NodeStatus::Pending,
            session_id: None,
            session_group: None,
            duration: None,
            attempts: 0,
            command: None,
            skip_if_no_python_changes: false,
            model: None,
            effort: None,
        });

        Orchestrator::new(repo, root.join("roles"))
            .finish(&mut run)
            .unwrap();

        assert_eq!(
            (
                run.cursor,
                run.nodes.iter().map(|node| node.status).collect::<Vec<_>>(),
                run.channel.last().map(|entry| entry.summary.as_str()),
            ),
            (
                3,
                vec![NodeStatus::Done, NodeStatus::Skipped, NodeStatus::Skipped],
                Some("run finished by operator"),
            )
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn finish_rejects_a_run_with_an_active_node() {
        let root = std::env::temp_dir().join(format!("miau-finish-active-{}", std::process::id()));
        let repo = FileRepository::new(root.join("runs"));
        let mut run = fixture(&root);
        run.nodes[1].status = NodeStatus::Running;

        let error = Orchestrator::new(repo, root.join("roles"))
            .finish(&mut run)
            .unwrap_err();

        assert!(matches!(error, OrchestratorError::RunIsActive));
        let _ = fs::remove_dir_all(root);
    }
}
