//! Ratatui and crossterm adapters.

pub mod channel;
mod decisions;
mod diagram;
pub mod flow;
pub mod handoff;
pub mod help;
pub mod layout;
mod pane;
mod prefill;
mod reference_finder;
mod references;
mod sources;

use crate::{
    execution::{
        application::{AgentConfig, Request},
        domain::{Event, EventKind, operator::OperatorRequest},
        infrastructure::{
            ConfiguredAdapter, RunningAgent, ShellAdapter,
            operator::{DIR_ENV, OperatorInbox},
            spawn,
        },
    },
    runs::{
        application::{ArtifactRepository, RunRepository, diagram_notes::Notes},
        domain::{Decision, Node, NodeStatus, Run, StepChangeError},
        infrastructure::FileRepository,
    },
    terminal::application::{
        Action, DetailView, Message, Mode, Model, PromptEditMode, PromptKind, PromptOperator,
        PromptPendingCommand, PromptTextObject, PromptWordStyle, StepSetting, SubmittedPrompt,
        artifact_review, diagram::SourceRepository, matching_run, next_choice,
        reference_finder::entries as reference_finder_entries,
    },
    workflow::{
        application::{Orchestrator, WorkingTreeRepository, decisions::Drafts},
        domain::{WorkflowConfig, WorkingTreeChange},
        infrastructure::{GitChangeDetector, GitWorkingTree, load_agents, load_workflow},
    },
};
use anyhow::{Result, anyhow};
use chrono::Utc;
use crossterm::{
    event::{
        EnableBracketedPaste, Event as TerminalEvent, EventStream, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    style::Print,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};
use futures_util::StreamExt;
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub struct UiConfig {
    pub runs: PathBuf,
    pub agents: PathBuf,
    pub workflow: PathBuf,
    pub roles: PathBuf,
}
struct App {
    ui: Model,
    runs: Vec<Run>,
    run: Option<Run>,
    artifact: String,
    reference_artifact: String,
    stream: Vec<String>,
    agent_activity: String,
    changes: Vec<WorkingTreeChange>,
    change_diff: String,
    working_tree_error: Option<String>,
    working_tree: GitWorkingTree,
    running: Option<RunningAgent>,
    inbox: Option<OperatorInbox>,
    operator_requests: Vec<OperatorRequest>,
    started: Option<Instant>,
    agents: HashMap<String, AgentConfig>,
    workflow: WorkflowConfig,
    repository: FileRepository,
    orchestrator: Orchestrator<FileRepository>,
}

fn handle_help_key(ui: &mut Model, key: KeyEvent) -> bool {
    if ui.help_open {
        match key.code {
            KeyCode::Esc | KeyCode::F(1) | KeyCode::Char('?') => ui.help_open = false,
            KeyCode::Up | KeyCode::Char('k') => ui.help_scroll = ui.help_scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => ui.help_scroll = ui.help_scroll.saturating_add(1),
            KeyCode::PageUp => ui.help_scroll = ui.help_scroll.saturating_sub(8),
            KeyCode::PageDown => ui.help_scroll = ui.help_scroll.saturating_add(8),
            KeyCode::Home => ui.help_scroll = 0,
            KeyCode::End => ui.help_scroll = u16::MAX,
            _ => {}
        }
        return true;
    }
    let typing = ui.reference_finder.is_some()
        || ui.run_title_draft.is_some()
        || matches!(ui.mode, Mode::Prompt(_))
            && (ui.prompt_edit_mode == PromptEditMode::Insert
                || ui.mode == Mode::Prompt(PromptKind::Answer));
    if key.code == KeyCode::F(1) || (key.code == KeyCode::Char('?') && !typing) {
        ui.help_open = true;
        ui.help_scroll = 0;
        return true;
    }
    false
}

fn reference_finder_message(key: KeyEvent) -> Option<Message> {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => Some(Message::CloseReferenceFinder),
        KeyCode::Enter => Some(Message::ChooseReference),
        KeyCode::Up => Some(Message::ReferenceFinderPrevious),
        KeyCode::Down => Some(Message::ReferenceFinderNext),
        KeyCode::Char('p' | 'k') if control => Some(Message::ReferenceFinderPrevious),
        KeyCode::Char('n' | 'j') if control => Some(Message::ReferenceFinderNext),
        KeyCode::Backspace => Some(Message::ReferenceFinderBackspace),
        KeyCode::Char(character) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
            Some(Message::ReferenceFinderInput(character))
        }
        _ => None,
    }
}

/// Keys for the one-line run title editor; Esc discards the draft and Enter is handled by the caller.
fn run_title_message(key: KeyEvent) -> Option<Message> {
    let modified = key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match key.code {
        KeyCode::Esc => Some(Message::CancelRunTitle),
        KeyCode::Backspace => Some(Message::RunTitleBackspace),
        KeyCode::Char(character) if !modified => Some(Message::RunTitleInput(character)),
        _ => None,
    }
}

/// What a key does in the step popup while its list of choices is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepKey {
    Close,
    Previous,
    Next,
    Agent,
    Choose(StepSetting),
    Session,
}

fn step_key(key: KeyEvent) -> Option<StepKey> {
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => Some(StepKey::Close),
        KeyCode::Up | KeyCode::Char('k') => Some(StepKey::Previous),
        KeyCode::Down | KeyCode::Char('j') => Some(StepKey::Next),
        KeyCode::Char('a') => Some(StepKey::Agent),
        KeyCode::Char('m') | KeyCode::Enter => Some(StepKey::Choose(StepSetting::Model)),
        KeyCode::Char('e') => Some(StepKey::Choose(StepSetting::Effort)),
        KeyCode::Char('s') => Some(StepKey::Session),
        _ => None,
    }
}

/// Keys for the list of choices of the step popup; Enter is handled by the caller.
fn choice_picker_message(key: KeyEvent) -> Option<Message> {
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => Some(Message::SelectPreviousChoice),
        KeyCode::Down | KeyCode::Char('j') => Some(Message::SelectNextChoice),
        KeyCode::Esc | KeyCode::Char('q') => Some(Message::CloseChoicePicker),
        _ => None,
    }
}

/// The configured value of `setting` for `agent`.
fn configured_setting(agent: &AgentConfig, setting: StepSetting) -> Option<&str> {
    match setting {
        StepSetting::Model => agent.model(),
        StepSetting::Effort => agent.effort(),
    }
}

/// The step popup opens from the run list or from an open run waiting for a decision.
fn opens_step_editor(code: KeyCode, mode: &Mode) -> bool {
    code == KeyCode::Char('m') && matches!(mode, Mode::RunList | Mode::Gate)
}

fn opens_reference_finder(code: KeyCode, mode: &Mode) -> bool {
    code == KeyCode::Char('/') && matches!(mode, Mode::Gate | Mode::Streaming)
}

fn opens_shell(code: KeyCode, mode: &Mode) -> bool {
    code == KeyCode::Char('!') && matches!(mode, Mode::RunList | Mode::Gate | Mode::Streaming)
}

fn asks_to_remove_run(code: KeyCode, mode: &Mode, has_runs: bool) -> bool {
    code == KeyCode::Char('d') && matches!(mode, Mode::RunList) && has_runs
}

/// The removal question stays over the list so the operator sees which run it deletes.
fn shows_run_list(mode: &Mode) -> bool {
    matches!(mode, Mode::RunList | Mode::Confirm(Action::Remove))
}

/// A project shows errors only at its current step, so an old error never labels a step under review.
fn shows_error(mode: &Mode, detail_view: DetailView, at_cursor: bool) -> bool {
    shows_run_list(mode)
        || at_cursor
        || matches!(detail_view, DetailView::Decisions | DetailView::Diagram)
}

fn returns_to_run_list(code: KeyCode, mode: &Mode) -> bool {
    code == KeyCode::Char('b') && matches!(mode, Mode::Gate)
}

fn returns_to_document(code: KeyCode, detail_view: DetailView) -> bool {
    code == KeyCode::Esc && detail_view == DetailView::Diagram
}

fn diagram_message(code: KeyCode) -> Option<Message> {
    match code {
        KeyCode::Up | KeyCode::Char('k') => Some(Message::DiagramPrevious),
        KeyCode::Down | KeyCode::Char('j') => Some(Message::DiagramNext),
        KeyCode::Enter => Some(Message::DiagramChild),
        KeyCode::Backspace => Some(Message::DiagramParent),
        KeyCode::Char(']') => Some(Message::DiagramNextSource),
        KeyCode::Char('}') => Some(Message::DiagramNextRelation),
        KeyCode::Char('H') => Some(Message::DiagramPan { x: -8, y: 0 }),
        KeyCode::Char('L') => Some(Message::DiagramPan { x: 8, y: 0 }),
        KeyCode::Char('K') => Some(Message::DiagramPan { x: 0, y: -4 }),
        KeyCode::Char('J') => Some(Message::DiagramPan { x: 0, y: 4 }),
        KeyCode::Home => Some(Message::DiagramHome),
        _ => None,
    }
}

fn can_finish(run: Option<&Run>, mode: &Mode) -> bool {
    matches!(mode, Mode::Gate)
        && run.is_some_and(|run| {
            run.current().is_some()
                && !run
                    .nodes
                    .iter()
                    .any(|node| node.status == NodeStatus::Running)
        })
}

fn confirmation_result_mode(action: Action, confirmed: bool) -> Option<Mode> {
    match (action, confirmed) {
        (Action::Quit, true) => None,
        (Action::Stop | Action::Finish, true) | (Action::Finish, false) => Some(Mode::Gate),
        (Action::Quit | Action::Stop, false) => Some(Mode::Streaming),
        (Action::Remove, _) => Some(Mode::RunList),
    }
}

fn prompt_kind(run: Option<&Run>, viewed_node: usize) -> Option<PromptKind> {
    let run = run?;
    let node = run.nodes.get(viewed_node)?;
    if node.command.is_some() {
        return None;
    }
    match node.status {
        NodeStatus::Pending if viewed_node == run.cursor => Some(PromptKind::Initial),
        NodeStatus::Done | NodeStatus::Failed => Some(PromptKind::Revision),
        NodeStatus::Pending | NodeStatus::Running | NodeStatus::Skipped => None,
    }
}

fn open_next_evaluation_prompt(ui: &mut Model, run: Option<&Run>) -> bool {
    let Some(run) = run else { return false };
    if !matches!(ui.mode, Mode::Gate)
        || run
            .nodes
            .iter()
            .any(|node| node.status == NodeStatus::Running)
        || prompt_kind(Some(run), ui.viewed_node) != Some(PromptKind::Revision)
    {
        return false;
    }
    let Some(evaluation) = run
        .evaluation_of(ui.viewed_node)
        .and_then(|step| run.nodes.get(step))
    else {
        return false;
    };
    ui.open_prompt(PromptKind::Revision);
    ui.update(Message::EnterPromptInsertMode);
    ui.update(Message::Paste(format!("Review the findings of {}, provided as Revision feedback in the upstream artifacts. Read the current files from disk and update this step's result to address the findings. Explain any findings you disagree with and preserve open human decisions. Return the complete updated artifact for human review.", evaluation.name)));
    ui.update(Message::LeavePromptInsertMode);
    true
}

fn handle_insert_prompt_key(ui: &mut Model, key: KeyEvent, prompt_width: usize) {
    match key.code {
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            ui.update(Message::LeavePromptInsertMode);
        }
        KeyCode::Esc => ui.update(Message::LeavePromptInsertMode),
        KeyCode::Backspace => ui.update(Message::Backspace),
        KeyCode::Delete => ui.update(Message::DeletePromptCharacter),
        KeyCode::Left => ui.update(Message::MovePromptLeft),
        KeyCode::Right => ui.update(Message::MovePromptRight),
        KeyCode::Up => ui.update(Message::MovePromptUp {
            width: prompt_width,
        }),
        KeyCode::Down => ui.update(Message::MovePromptDown {
            width: prompt_width,
        }),
        KeyCode::Char(c) => ui.update(Message::Input(c)),
        _ => {}
    }
}

fn handle_normal_prompt_key(ui: &mut Model, code: KeyCode, prompt_width: usize) {
    if let Some(pending) = ui.take_prompt_pending_command() {
        match (pending, code) {
            (PromptPendingCommand::Goto, KeyCode::Char('g')) => {
                ui.update(Message::MovePromptToStart);
            }
            (PromptPendingCommand::Operator(PromptOperator::Delete), KeyCode::Char('d')) => ui
                .update(Message::EditPromptLine {
                    operator: PromptOperator::Delete,
                }),
            (PromptPendingCommand::Operator(PromptOperator::Yank), KeyCode::Char('y')) => ui
                .update(Message::EditPromptLine {
                    operator: PromptOperator::Yank,
                }),
            (PromptPendingCommand::Operator(operator), KeyCode::Char('i')) => {
                ui.begin_prompt_text_object(operator, PromptTextObject::Inner);
            }
            (PromptPendingCommand::Operator(operator), KeyCode::Char('a')) => {
                ui.begin_prompt_text_object(operator, PromptTextObject::Around);
            }
            (
                PromptPendingCommand::TextObject {
                    operator,
                    text_object,
                },
                KeyCode::Char('w'),
            ) => ui.update(Message::EditPromptWord {
                operator,
                text_object,
                style: PromptWordStyle::Word,
            }),
            (
                PromptPendingCommand::TextObject {
                    operator,
                    text_object,
                },
                KeyCode::Char('W'),
            ) => ui.update(Message::EditPromptWord {
                operator,
                text_object,
                style: PromptWordStyle::BigWord,
            }),
            _ => {}
        }
        return;
    }

    match code {
        KeyCode::Esc => ui.cancel_prompt(),
        KeyCode::Left | KeyCode::Char('h') => ui.update(Message::MovePromptLeft),
        KeyCode::Right | KeyCode::Char('l') => ui.update(Message::MovePromptRight),
        KeyCode::Up | KeyCode::Char('k') => ui.update(Message::MovePromptUp {
            width: prompt_width,
        }),
        KeyCode::Down | KeyCode::Char('j') => ui.update(Message::MovePromptDown {
            width: prompt_width,
        }),
        KeyCode::Char('i') => ui.update(Message::EnterPromptInsertMode),
        KeyCode::Char('a') => {
            ui.update(Message::MovePromptRight);
            ui.update(Message::EnterPromptInsertMode);
        }
        KeyCode::Char('I') => {
            ui.update(Message::MovePromptToFirstNonBlank);
            ui.update(Message::EnterPromptInsertMode);
        }
        KeyCode::Char('A') => {
            ui.update(Message::MovePromptToEnd);
            ui.update(Message::EnterPromptInsertMode);
        }
        KeyCode::Char('o') => ui.update(Message::OpenPromptLineBelow),
        KeyCode::Char('O') => ui.update(Message::OpenPromptLineAbove),
        KeyCode::Char('x') | KeyCode::Delete => ui.update(Message::DeletePromptCharacter),
        KeyCode::Char('0') | KeyCode::Home => ui.update(Message::MovePromptToStart),
        KeyCode::Char('$') | KeyCode::End => ui.update(Message::MovePromptToEnd),
        KeyCode::Char('^') => ui.update(Message::MovePromptToFirstNonBlank),
        KeyCode::Char('w') => ui.update(Message::MovePromptWordForward {
            style: PromptWordStyle::Word,
        }),
        KeyCode::Char('W') => ui.update(Message::MovePromptWordForward {
            style: PromptWordStyle::BigWord,
        }),
        KeyCode::Char('b') => ui.update(Message::MovePromptWordBackward {
            style: PromptWordStyle::Word,
        }),
        KeyCode::Char('B') => ui.update(Message::MovePromptWordBackward {
            style: PromptWordStyle::BigWord,
        }),
        KeyCode::Char('e') => ui.update(Message::MovePromptWordEnd {
            style: PromptWordStyle::Word,
        }),
        KeyCode::Char('E') => ui.update(Message::MovePromptWordEnd {
            style: PromptWordStyle::BigWord,
        }),
        KeyCode::Char('g') => ui.begin_prompt_g_prefix(),
        KeyCode::Char('G') => ui.update(Message::MovePromptToEnd),
        KeyCode::Char('d') => ui.begin_prompt_operator(PromptOperator::Delete),
        KeyCode::Char('D') => ui.update(Message::DeletePromptToLineEnd),
        KeyCode::Char('c') => ui.begin_prompt_operator(PromptOperator::Change),
        KeyCode::Char('y') => ui.begin_prompt_operator(PromptOperator::Yank),
        KeyCode::Char('Y') => ui.update(Message::EditPromptLine {
            operator: PromptOperator::Yank,
        }),
        KeyCode::Char('p') => ui.update(Message::PastePromptAfter),
        _ => {}
    }
}

fn activity_for_event(kind: &EventKind) -> String {
    match kind {
        EventKind::Progress(message) => message.clone(),
        EventKind::Text(_) => "writing a response".into(),
        EventKind::Reasoning(_) => "thinking".into(),
        EventKind::ToolCall { name, .. } => format!("using {name}"),
        EventKind::FileChange { path, .. } => format!("changing {}", path.display()),
        EventKind::SessionStarted { .. } => "session started".into(),
        EventKind::Done { .. } => "waiting for your decision".into(),
        EventKind::Failed { .. } => "needs your attention".into(),
    }
}

impl App {
    fn load(config: UiConfig) -> Result<Self> {
        let repository = FileRepository::new(config.runs);
        let runs = repository.list()?;
        Ok(Self {
            ui: Model::default(),
            runs,
            run: None,
            artifact: String::new(),
            reference_artifact: String::new(),
            stream: vec![],
            agent_activity: String::new(),
            changes: vec![],
            change_diff: String::new(),
            working_tree_error: None,
            working_tree: GitWorkingTree,
            running: None,
            inbox: None,
            operator_requests: vec![],
            started: None,
            agents: load_agents(&config.agents)?,
            workflow: load_workflow(&config.workflow)?,
            orchestrator: Orchestrator::new(repository.clone(), config.roles),
            repository,
        })
    }

    fn create_run(&mut self) -> Result<()> {
        let next = self
            .runs
            .iter()
            .filter_map(|r| r.id.parse::<u32>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        let nodes = self
            .workflow
            .nodes
            .iter()
            .map(|n| Node {
                name: n.name.clone(),
                agent: n.agent.clone().unwrap_or_else(|| "shell".into()),
                role: n.role.clone().unwrap_or_else(|| "command".into()),
                writes: n.writes.clone().unwrap_or_else(|| format!("{}.md", n.name)),
                status: NodeStatus::Pending,
                session_id: None,
                session_group: n.session_group.clone(),
                duration: None,
                attempts: 0,
                command: n.command.clone(),
                skip_if_no_python_changes: n.skip_if_no_python_changes,
                model: None,
                effort: None,
            })
            .collect();
        let run = Run {
            id: format!("{next:03}"),
            title: None,
            project: std::env::current_dir()?,
            spec: None,
            nodes,
            cursor: 0,
            channel: vec![],
            created_at: Utc::now(),
            rework: Default::default(),
        };
        self.repository.save(&run)?;
        self.runs.insert(0, run);
        self.ui.selected = 0;
        self.open_selected()
    }

    /// Save the typed title on the selected run, reloading it so other fields stay canonical.
    fn rename_selected(&mut self) -> Result<()> {
        let Some(title) = self.ui.run_title_draft.take() else {
            return Ok(());
        };
        let Some(listed) = self.runs.get_mut(self.ui.selected) else {
            return Ok(());
        };
        let mut run = self.repository.load(&listed.id)?;
        run.rename(&title);
        self.repository.save(&run)?;
        *listed = run;
        Ok(())
    }

    /// The run whose steps the step popup shows: the selected run on the run list, else the open run.
    fn step_run(&self) -> Option<&Run> {
        if matches!(self.ui.mode, Mode::RunList) {
            self.runs.get(self.ui.selected)
        } else {
            self.run.as_ref()
        }
    }

    fn selected_step(&self) -> Option<(&Run, usize)> {
        let editor = self.ui.step_editor.as_ref()?;
        let run = self.step_run()?;
        (editor.selected < run.nodes.len()).then_some((run, editor.selected))
    }

    fn open_step_editor(&mut self) {
        let Some(run) = self.step_run().filter(|run| !run.nodes.is_empty()) else {
            return;
        };
        let selected = run.cursor.min(run.nodes.len() - 1);
        self.ui.update(Message::OpenStepEditor { selected });
    }

    /// Apply `change` to the stored run and show the result in the run list and the open run.
    /// A refused change leaves the run as it is and shows why in the popup.
    fn change_step(
        &mut self,
        change: impl FnOnce(&mut Run) -> Result<(), StepChangeError>,
    ) -> Result<()> {
        let Some(id) = self.step_run().map(|run| run.id.clone()) else {
            return Ok(());
        };
        let mut run = self.repository.load(&id)?;
        if let Err(error) = change(&mut run) {
            self.ui.update(Message::StepEditorError(error.to_string()));
            return Ok(());
        }
        self.repository.save(&run)?;
        if let Some(listed) = self.runs.iter_mut().find(|listed| listed.id == id) {
            *listed = run.clone();
        }
        if self.run.as_ref().is_some_and(|open| open.id == id) {
            self.run = Some(run);
        }
        Ok(())
    }

    fn step_key(&mut self, key: StepKey) -> Result<()> {
        let Some((run, step)) = self.selected_step() else {
            self.ui.update(Message::CloseStepEditor);
            return Ok(());
        };
        let node = &run.nodes[step];
        match key {
            StepKey::Close => self.ui.update(Message::CloseStepEditor),
            StepKey::Previous => self.ui.update(Message::SelectPreviousStep),
            StepKey::Next => {
                let last = run.nodes.len() - 1;
                self.ui.update(Message::SelectNextStep { last });
            }
            StepKey::Agent => {
                let mut agents: Vec<_> = self.agents.keys().cloned().collect();
                agents.sort();
                if let Some(agent) = next_choice(&agents, &node.agent) {
                    self.change_step(|run| run.choose_step_agent(step, &agent))?;
                }
            }
            StepKey::Choose(_) if node.command.is_some() => {
                self.ui.update(Message::StepEditorError(
                    StepChangeError::Command.to_string(),
                ));
            }
            StepKey::Choose(setting) => {
                let agent = self.agents.get(&node.agent);
                let (choices, own, name) = match setting {
                    StepSetting::Model => (
                        agent.map(AgentConfig::model_choices),
                        node.model.as_deref(),
                        "models",
                    ),
                    StepSetting::Effort => (
                        agent.map(AgentConfig::effort_choices),
                        node.effort.as_deref(),
                        "efforts",
                    ),
                };
                let choices = choices.unwrap_or_default();
                if choices.is_empty() {
                    self.ui.update(Message::StepEditorError(format!(
                        "no {name} for {}; add `{name}` to agents.toml",
                        node.agent
                    )));
                } else {
                    let current = own
                        .or_else(|| agent.and_then(|agent| configured_setting(agent, setting)))
                        .map(str::to_owned);
                    self.ui.update(Message::OpenChoicePicker {
                        setting,
                        choices,
                        current,
                    });
                }
            }
            StepKey::Session => {
                let choices: Vec<_> = std::iter::once(None)
                    .chain(run.session_choices(step).into_iter().map(Some))
                    .collect();
                if let Some(from) = next_choice(&choices, &run.session_source(step)) {
                    self.change_step(|run| run.continue_session(step, from))?;
                }
            }
        }
        Ok(())
    }

    fn save_step_choice(&mut self) -> Result<()> {
        let Some((run, step)) = self.selected_step() else {
            return Ok(());
        };
        let Some((setting, value)) = self.ui.step_editor.as_ref().and_then(|editor| {
            let picker = editor.picker.as_ref()?;
            Some((picker.setting, picker.chosen()?.to_owned()))
        }) else {
            return Ok(());
        };
        let configured = self
            .agents
            .get(&run.nodes[step].agent)
            .and_then(|agent| configured_setting(agent, setting))
            .map(str::to_owned);
        self.ui.update(Message::CloseChoicePicker);
        self.change_step(|run| match setting {
            StepSetting::Model => run.choose_step_model(step, &value, configured.as_deref()),
            StepSetting::Effort => run.choose_step_effort(step, &value, configured.as_deref()),
        })
    }

    fn open_selected(&mut self) -> Result<()> {
        let Some(run) = self.runs.get(self.ui.selected) else {
            return Ok(());
        };
        let mut loaded = self.repository.load(&run.id)?;
        if let Some(node) = loaded.current_mut()
            && node.status == NodeStatus::Running
        {
            node.status = NodeStatus::Failed;
            loaded.channel.push(crate::runs::domain::ChannelEntry::new(
                "miau",
                Some("you".into()),
                "interrupted process detected on resume",
            ));
            self.repository.save(&loaded)?;
        }
        self.run = Some(loaded);
        self.ui.viewed_node = self
            .run
            .as_ref()
            .map_or(0, |run| run.cursor.min(run.nodes.len().saturating_sub(1)));
        self.reload_artifact()?;
        self.ui.mode = self
            .run
            .as_ref()
            .and_then(Run::current)
            .map_or(Mode::Gate, |n| match n.status {
                NodeStatus::Running => Mode::Gate,
                NodeStatus::Done | NodeStatus::Failed => Mode::Gate,
                _ => Mode::Gate,
            });
        Ok(())
    }

    fn browse_node(&mut self, forward: bool) -> Result<()> {
        let diagram = self.ui.detail_view == DetailView::Diagram;
        if forward {
            let last = self
                .run
                .as_ref()
                .map_or(0, |run| run.nodes.len().saturating_sub(1));
            self.ui.update(Message::ViewNextNode { last });
        } else {
            self.ui.update(Message::ViewPreviousNode);
        }
        if !diagram {
            self.ui.diagram = Default::default();
        }
        self.reload_artifact()?;
        if diagram {
            self.ui.detail_view = DetailView::Diagram;
        }
        Ok(())
    }

    fn reload_reference(&mut self) -> Result<()> {
        self.reference_artifact.clear();
        if let Some(run) = &self.run
            && let Some(node) = run.nodes.get(self.ui.reference_node)
        {
            self.reference_artifact = self.repository.read(&run.id, &node.writes)?;
        }
        Ok(())
    }

    /// Read every step's artifact from disk so the finder never searches stale text.
    fn open_reference_finder(&mut self) -> Result<()> {
        let Some(run) = &self.run else {
            return Ok(());
        };
        let artifacts = run
            .nodes
            .iter()
            .map(|node| self.repository.read(&run.id, &node.writes))
            .collect::<Result<Vec<_>, _>>()?;
        let entries =
            reference_finder_entries(run.nodes.iter().zip(&artifacts).map(|(node, artifact)| {
                (node.name.as_str(), node.writes.as_str(), artifact.as_str())
            }));
        self.ui.update(Message::OpenReferenceFinder(entries));
        Ok(())
    }

    fn reload_artifact(&mut self) -> Result<()> {
        self.reload_reference()?;
        self.artifact = match self.run.as_ref() {
            Some(run) => match run.nodes.get(self.ui.viewed_node) {
                Some(node) => self.repository.read(&run.id, &node.writes)?,
                None => String::new(),
            },
            None => String::new(),
        };
        self.ui.load_decisions(&self.artifact);
        self.ui.diagram.load(&self.artifact);
        self.ui.diagram_notes = match self.run.as_ref() {
            Some(run) => Notes::load(&self.repository, &run.id, self.ui.viewed_node)?,
            None => Notes::default(),
        };
        self.ui.decision_drafts = match self.run.as_ref() {
            Some(run) => Drafts::load(&self.repository, &run.id, self.ui.viewed_node)?,
            None => Drafts::default(),
        };
        Ok(())
    }

    fn handle_answer_key(&mut self, key: KeyEvent, width: usize) -> Result<()> {
        if key.code == KeyCode::Esc
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            self.save_answer()?;
            self.ui.cancel_prompt();
        } else {
            if key.code == KeyCode::Enter {
                self.ui.update(Message::Input('\n'));
            } else {
                handle_insert_prompt_key(&mut self.ui, key, width);
            }
            self.save_answer()?;
        }
        Ok(())
    }

    fn save_answer(&mut self) -> Result<()> {
        if self.ui.mode == Mode::Prompt(PromptKind::DiagramNote) {
            if let (Some(graph), Some(node), Some(run)) = (
                &self.ui.diagram.graph,
                self.ui.diagram.selected_node(),
                &self.run,
            ) {
                let mut notes = self.ui.diagram_notes.clone();
                notes.set(graph, &node.id, self.ui.prompt.clone());
                notes.save(&self.repository, &run.id, self.ui.viewed_node)?;
                self.ui.diagram_notes = notes;
            }
            return Ok(());
        }
        if self.ui.mode != Mode::Prompt(PromptKind::Answer) {
            return Ok(());
        }
        if let Some(question) = self.ui.questions.get(self.ui.decision_selected) {
            self.ui
                .decision_drafts
                .set(question, self.ui.prompt.clone());
            if let Some(run) = self.run.as_ref() {
                self.ui
                    .decision_drafts
                    .save(&self.repository, &run.id, self.ui.viewed_node)?;
            }
        }
        Ok(())
    }

    fn open_diagram_note(&mut self) -> Result<()> {
        let previous = self.ui.diagram.graph.clone();
        let selected = self.ui.diagram.selected_node().map(|node| node.id.clone());
        self.reload_artifact()?;
        self.ui.detail_view = DetailView::Diagram;
        if self.ui.diagram.graph != previous
            || self.ui.diagram.selected_node().map(|node| &node.id) != selected.as_ref()
        {
            self.ui.error = Some("Diagram changed on disk. Review it before adding notes.".into());
            return Ok(());
        }
        self.ui.open_diagram_note();
        Ok(())
    }

    fn diagram_feedback(&mut self) -> Result<Option<String>> {
        let previous = self.ui.diagram.graph.clone();
        self.reload_artifact()?;
        self.ui.detail_view = DetailView::Diagram;
        if self.ui.diagram.graph != previous {
            self.ui.error = Some("Diagram changed on disk. Review it before submitting notes; previous notes remain saved.".into());
            return Ok(None);
        }
        let feedback = self
            .ui
            .diagram
            .graph
            .as_ref()
            .and_then(|graph| self.ui.diagram_notes.feedback(graph));
        if feedback.is_none() {
            self.ui.error = Some("Add a note with n before submitting.".into());
        }
        Ok(feedback)
    }

    async fn submit_diagram_notes(&mut self) -> Result<()> {
        if self.running.is_some()
            || !self.prompt_ready()
            || self.selected_prompt_kind() != Some(PromptKind::Revision)
        {
            return Ok(());
        }
        let Some(note) = self.diagram_feedback()? else {
            return Ok(());
        };
        if let Some(run) = self.run.as_mut() {
            self.ui.pending_prompt = if self.ui.viewed_node == run.cursor {
                self.orchestrator.decide(run, Decision::Revise { note })?
            } else {
                Some(self.orchestrator.revisit(run, self.ui.viewed_node, note)?)
            };
        }
        self.start_current().await
    }

    async fn submit_answers(&mut self) -> Result<()> {
        if self.running.is_some()
            || !self.prompt_ready()
            || self.selected_prompt_kind() != Some(PromptKind::Revision)
        {
            return Ok(());
        }
        let previous = self.ui.questions.clone();
        self.reload_artifact()?;
        if self.ui.questions != previous {
            self.ui.error = Some(
                "Decisions changed on disk. Review the current questions before submitting.".into(),
            );
            return Ok(());
        }
        let Some(note) = self.ui.decision_drafts.feedback(&self.ui.questions) else {
            self.ui.error = Some("Enter an answer before submitting.".into());
            return Ok(());
        };
        if let Some(run) = self.run.as_mut() {
            self.ui.pending_prompt = if self.ui.viewed_node == run.cursor {
                self.orchestrator.decide(run, Decision::Revise { note })?
            } else {
                Some(self.orchestrator.revisit(run, self.ui.viewed_node, note)?)
            };
        }
        self.start_current().await
    }

    fn reload_working_tree(&mut self) {
        let Some(project) = self.run.as_ref().map(|run| run.project.as_path()) else {
            self.changes.clear();
            self.change_diff.clear();
            self.working_tree_error = None;
            return;
        };
        match self.working_tree.changes(project) {
            Ok(changes) => {
                self.changes = changes;
                self.working_tree_error = None;
                self.ui.change_selected = self
                    .ui
                    .change_selected
                    .min(self.changes.len().saturating_sub(1));
                self.reload_change_diff();
            }
            Err(error) => {
                self.changes.clear();
                self.change_diff.clear();
                self.working_tree_error = Some(error.to_string());
            }
        }
    }

    fn reload_change_diff(&mut self) {
        let selected = self.changes.get(self.ui.change_selected);
        self.change_diff = match (self.run.as_ref(), selected) {
            (Some(run), Some(change)) => self
                .working_tree
                .diff(&run.project, change)
                .unwrap_or_else(|error| format!("Unable to load diff: {error}")),
            _ => String::new(),
        };
    }

    fn refresh_working_tree_if_visible(&mut self) {
        if self.ui.detail_view == DetailView::Changes {
            self.reload_working_tree();
        }
    }

    fn return_to_run_list(&mut self) {
        self.ui.return_to_run_list();
        self.run = None;
        self.artifact.clear();
        self.stream.clear();
        self.agent_activity.clear();
        self.changes.clear();
        self.change_diff.clear();
        self.working_tree_error = None;
    }

    async fn start_current(&mut self) -> Result<()> {
        let pending_prompt = self.ui.pending_prompt.clone();
        let run = self
            .run
            .as_mut()
            .ok_or_else(|| anyhow!("no run selected"))?;
        let node = loop {
            let candidate = run
                .current()
                .cloned()
                .ok_or_else(|| anyhow!("workflow complete"))?;
            let should_skip = candidate.command.is_some()
                && candidate.skip_if_no_python_changes
                && matches!(
                    GitChangeDetector::has_python_changes(&run.project),
                    Ok(false)
                );
            if !should_skip {
                break candidate;
            }
            if let Some(current) = run.current_mut() {
                current.status = NodeStatus::Skipped;
            }
            run.channel.push(crate::runs::domain::ChannelEntry::new(
                "miau",
                Some("you".into()),
                format!("skipped {}: no Python changes", candidate.name),
            ));
            run.cursor += 1;
            self.repository.save(run)?;
        };
        let resume = self
            .orchestrator
            .session_for_current(run)
            .map(str::to_owned);
        if node.attempts == 0
            && let Some(prompt) = pending_prompt.as_deref()
        {
            run.name_from_prompt(prompt);
        }
        self.orchestrator.begin(run)?;
        self.ui.viewed_node = run.cursor;
        let mut request = Request {
            prompt: if node.command.is_none() {
                self.orchestrator
                    .assemble_prompt(run, pending_prompt.as_deref())?
            } else {
                String::new()
            },
            cwd: run.project.clone(),
            resume,
            schema: None,
            model: node.model.clone(),
            effort: node.effort.clone(),
            env: vec![],
        };
        let raw_log = self
            .repository
            .run_dir(&run.id)
            .join("events")
            .join(format!("{}.jsonl", node.name));
        let operator_dir = std::path::absolute(self.repository.run_dir(&run.id).join("requests"))?;
        self.stream.clear();
        self.operator_requests.clear();
        self.inbox = match OperatorInbox::open(&operator_dir) {
            Ok(inbox) => {
                request.env = vec![(
                    DIR_ENV.to_owned(),
                    operator_dir.to_string_lossy().into_owned(),
                )];
                Some(inbox)
            }
            Err(error) => {
                // The agent still runs; its `miau ask` calls report that no operator is reachable.
                self.stream
                    .push(format!("operator requests are unavailable: {error}"));
                None
            }
        };
        self.agent_activity = "starting".into();
        self.ui.error = None;
        self.started = Some(Instant::now());
        self.running = if let Some(command) = node.command {
            Some(spawn(ShellAdapter::new(&node.name, command), request, &raw_log).await?)
        } else {
            let config = self
                .agents
                .get(&node.agent)
                .cloned()
                .ok_or_else(|| anyhow!("agent '{}' is not configured", node.agent))?;
            Some(
                spawn(
                    ConfiguredAdapter::new(&node.agent, config)?,
                    request,
                    &raw_log,
                )
                .await?,
            )
        };
        self.ui.pending_prompt = None;
        self.ui.begin_streaming();
        Ok(())
    }

    fn accept_event(&mut self, event: Event) -> Result<()> {
        self.agent_activity = activity_for_event(&event.kind);
        let refresh_working_tree = matches!(
            event.kind,
            EventKind::FileChange { .. } | EventKind::Done { .. } | EventKind::Failed { .. }
        );
        match &event.kind {
            EventKind::Progress(_) => {}
            EventKind::Text(text) | EventKind::Reasoning(text) => {
                self.stream.extend(text.lines().map(str::to_owned))
            }
            EventKind::ToolCall { name, summary } => self.stream.push(format!("{name}: {summary}")),
            EventKind::FileChange { path, kind } => {
                self.stream.push(format!("{kind:?}: {}", path.display()))
            }
            EventKind::Failed { message } => self.ui.error = Some(message.clone()),
            _ => {}
        }
        if matches!(
            event.kind,
            EventKind::SessionStarted { .. } | EventKind::Done { .. } | EventKind::Failed { .. }
        ) && let Some(run) = self.run.as_mut()
        {
            self.orchestrator.apply_event(
                run,
                &event,
                self.started.map_or(Duration::ZERO, |at| at.elapsed()),
            )?;
        }
        if matches!(
            event.kind,
            EventKind::Done { .. } | EventKind::Failed { .. }
        ) {
            self.ui.mode = Mode::Gate;
            self.reload_artifact()?;
        }
        if refresh_working_tree {
            self.refresh_working_tree_if_visible();
        }
        Ok(())
    }

    fn stream_closed(&mut self) -> Result<()> {
        if matches!(self.ui.mode, Mode::Streaming) {
            let still_running = self
                .run
                .as_ref()
                .and_then(Run::current)
                .is_some_and(|n| n.status == NodeStatus::Running);
            if still_running {
                let text = self.stream.join("\n");
                let agent = self
                    .run
                    .as_ref()
                    .and_then(Run::current)
                    .map(|n| n.agent.clone())
                    .unwrap_or_else(|| "agent".into());
                self.accept_event(Event::now(
                    agent,
                    EventKind::Done {
                        text,
                        session_id: None,
                    },
                ))?;
            }
        }
        self.running = None;
        self.close_inbox();
        Ok(())
    }

    /// Stops listening once no agent can receive an answer.
    fn close_inbox(&mut self) {
        self.inbox = None;
        self.operator_requests.clear();
    }

    /// Reloads waiting requests from disk and reports whether a new one arrived.
    fn refresh_operator_requests(&mut self) -> bool {
        let Some(Ok(pending)) = self.inbox.as_ref().map(OperatorInbox::pending) else {
            return false;
        };
        let newest = |requests: &[OperatorRequest]| requests.last().map(|request| request.id);
        let has_new = newest(&pending) > newest(&self.operator_requests);
        self.operator_requests = pending;
        has_new
    }

    async fn key(
        &mut self,
        key: KeyEvent,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    ) -> Result<bool> {
        if handle_help_key(&mut self.ui, key) {
            return Ok(false);
        }
        if self.ui.reference_finder.is_some() {
            if let Some(message) = reference_finder_message(key) {
                let choose = message == Message::ChooseReference;
                self.ui.update(message);
                if choose && self.ui.reference_finder.is_none() {
                    self.reload_reference()?;
                }
            }
            return Ok(false);
        }
        if self.ui.run_title_draft.is_some() {
            if key.code == KeyCode::Enter {
                self.rename_selected()?;
            } else if let Some(message) = run_title_message(key) {
                self.ui.update(message);
            }
            return Ok(false);
        }
        if let Some(editor) = &self.ui.step_editor {
            if editor.picker.is_none() {
                if let Some(step_key) = step_key(key) {
                    self.step_key(step_key)?;
                }
            } else if key.code == KeyCode::Enter {
                self.save_step_choice()?;
            } else if let Some(message) = choice_picker_message(key) {
                self.ui.update(message);
            }
            return Ok(false);
        }
        let code = key.code;
        match &self.ui.mode {
            Mode::Confirm(action) => {
                let action = *action;
                return match code {
                    KeyCode::Char('y') => {
                        match action {
                            Action::Quit | Action::Stop => self.stop_running()?,
                            Action::Finish => self.finish_run()?,
                            Action::Remove => self.remove_selected()?,
                        }
                        let mode = confirmation_result_mode(action, true);
                        let should_quit = mode.is_none();
                        if let Some(mode) = mode {
                            self.ui.mode = mode;
                        }
                        Ok(should_quit)
                    }
                    KeyCode::Char('n') | KeyCode::Esc => {
                        if let Some(mode) = confirmation_result_mode(action, false) {
                            self.ui.mode = mode;
                        }
                        Ok(false)
                    }
                    _ => Ok(false),
                };
            }
            Mode::Prompt(_) => {
                let prompt_width = terminal.size()?.width.saturating_sub(2).max(1) as usize;
                if self.ui.mode == Mode::Prompt(PromptKind::Answer) {
                    self.handle_answer_key(key, prompt_width)?;
                    return Ok(false);
                }
                let answering = matches!(
                    self.ui.mode,
                    Mode::Prompt(PromptKind::Answer | PromptKind::DiagramNote)
                );
                if answering && code == KeyCode::Enter {
                    if self.ui.prompt_edit_mode == PromptEditMode::Insert {
                        self.ui.update(Message::Input('\n'));
                        self.save_answer()?;
                    } else {
                        self.save_answer()?;
                        self.ui.cancel_prompt();
                    }
                    return Ok(false);
                }
                if answering
                    && code == KeyCode::Esc
                    && self.ui.prompt_edit_mode == PromptEditMode::Normal
                {
                    self.save_answer()?;
                    self.ui.cancel_prompt();
                    return Ok(false);
                }
                if code == KeyCode::Enter {
                    if let Some(SubmittedPrompt::Revision(note)) = self.ui.submit_prompt() {
                        if let Some(run) = self.run.as_mut() {
                            self.ui.pending_prompt = if self.ui.viewed_node == run.cursor {
                                self.orchestrator.decide(run, Decision::Revise { note })?
                            } else {
                                Some(self.orchestrator.revisit(run, self.ui.viewed_node, note)?)
                            };
                        }
                        self.start_current().await?;
                    }
                    return Ok(false);
                }

                if self.ui.prompt_edit_mode == PromptEditMode::Normal {
                    handle_normal_prompt_key(&mut self.ui, code, prompt_width);
                    self.save_answer()?;
                    return Ok(false);
                }

                handle_insert_prompt_key(&mut self.ui, key, prompt_width);
                self.save_answer()?;
                return Ok(false);
            }
            _ => {}
        }
        if code == KeyCode::Char('q') {
            if matches!(self.ui.mode, Mode::Streaming) {
                self.ui.mode = Mode::Confirm(Action::Quit);
                return Ok(false);
            }
            return Ok(true);
        }
        if code == KeyCode::Char('x') && matches!(self.ui.mode, Mode::Streaming) {
            self.ui.mode = Mode::Confirm(Action::Stop);
            return Ok(false);
        }
        if opens_shell(code, &self.ui.mode) {
            self.shell(terminal).await?;
            return Ok(false);
        }
        if code == KeyCode::Char('f') && can_finish(self.run.as_ref(), &self.ui.mode) {
            self.ui.mode = Mode::Confirm(Action::Finish);
            return Ok(false);
        }
        if asks_to_remove_run(code, &self.ui.mode, !self.runs.is_empty()) {
            self.ui.update(Message::ClearRunIdQuery);
            self.ui.error = None;
            self.ui.mode = Mode::Confirm(Action::Remove);
            return Ok(false);
        }
        if opens_step_editor(code, &self.ui.mode) {
            self.ui.update(Message::ClearRunIdQuery);
            self.open_step_editor();
            return Ok(false);
        }
        if matches!(self.ui.mode, Mode::RunList) {
            self.ui.error = None;
            let last = self.runs.len().saturating_sub(1);
            let ids = || self.runs.iter().map(|run| run.id.clone()).collect();
            match code {
                KeyCode::Char(character) if character.is_ascii_digit() => {
                    self.ui.update(Message::RunIdInput {
                        character,
                        ids: ids(),
                    });
                    return Ok(false);
                }
                KeyCode::Backspace if !self.ui.run_id_query.is_empty() => {
                    self.ui.update(Message::RunIdBackspace { ids: ids() });
                    return Ok(false);
                }
                KeyCode::Enter if !self.ui.run_id_query.is_empty() => {
                    let query = self.ui.run_id_query.as_str();
                    if matching_run(self.runs.iter().map(|run| run.id.as_str()), query).is_some() {
                        self.ui.update(Message::ClearRunIdQuery);
                        self.open_selected()?;
                    }
                    return Ok(false);
                }
                _ => self.ui.update(Message::ClearRunIdQuery),
            }
            match code {
                KeyCode::Char('n') => self.create_run()?,
                KeyCode::Char('t') => {
                    if let Some(run) = self.runs.get(self.ui.selected) {
                        self.ui.update(Message::EditRunTitle(run.title.clone()));
                    }
                }
                KeyCode::Enter => self.open_selected()?,
                KeyCode::Up | KeyCode::Char('k') => self.ui.update(Message::SelectPrevious),
                KeyCode::Down | KeyCode::Char('j') => self.ui.update(Message::SelectNext { last }),
                KeyCode::Home | KeyCode::Char('g') => self.ui.update(Message::SelectFirst),
                KeyCode::End | KeyCode::Char('G') => self.ui.update(Message::SelectLast { last }),
                KeyCode::PageUp => self.ui.update(Message::SelectPageUp),
                KeyCode::PageDown => self.ui.update(Message::SelectPageDown { last }),
                _ => {}
            }
            return Ok(false);
        }
        match code {
            _ if returns_to_run_list(code, &self.ui.mode) => {
                self.return_to_run_list();
            }
            _ if returns_to_document(code, self.ui.detail_view) => {
                self.ui.detail_view = DetailView::Artifact;
                self.ui.focus = crate::terminal::application::Focus::Flow;
                self.ui.flow_scroll = 0;
            }
            KeyCode::Char('v') => {
                let view = self.ui.detail_view;
                self.reload_artifact()?;
                self.ui.detail_view = view;
                self.ui.update(Message::ToggleDetailView {
                    has_review: artifact_review(&self.artifact).is_some(),
                });
                self.refresh_working_tree_if_visible();
            }
            _ if opens_reference_finder(code, &self.ui.mode) => self.open_reference_finder()?,
            KeyCode::Char('c') => {
                self.ui.update(Message::ToggleReferences);
                self.reload_reference()?;
            }
            KeyCode::Left | KeyCode::Right
                if self.ui.references_open
                    && self.ui.focus == crate::terminal::application::Focus::Channel =>
            {
                let last = self
                    .run
                    .as_ref()
                    .map_or(0, |run| run.nodes.len().saturating_sub(1));
                self.ui.update(if code == KeyCode::Left {
                    Message::PreviousReference
                } else {
                    Message::NextReference { last }
                });
                self.reload_reference()?;
            }
            KeyCode::Char('R')
                if self.ui.references_open
                    && self.ui.focus == crate::terminal::application::Focus::Channel =>
            {
                self.reload_reference()?;
            }
            KeyCode::Left => self.browse_node(false)?,
            KeyCode::Right => self.browse_node(true)?,
            KeyCode::Tab => self.ui.update(Message::ToggleFocus),
            KeyCode::Char('g') => {
                self.reload_artifact()?;
                self.ui.detail_view = DetailView::Diagram;
                self.ui.focus = crate::terminal::application::Focus::Flow;
            }
            KeyCode::Char('n')
                if self.ui.detail_view == DetailView::Diagram
                    && self.ui.focus == crate::terminal::application::Focus::Flow
                    && self.prompt_ready()
                    && self.running.is_none() =>
            {
                self.open_diagram_note()?;
            }
            KeyCode::Char('S')
                if self.ui.detail_view == DetailView::Diagram
                    && self.ui.focus == crate::terminal::application::Focus::Flow =>
            {
                self.submit_diagram_notes().await?;
            }
            KeyCode::Char('R') if self.ui.detail_view == DetailView::Diagram => {
                self.reload_artifact()?;
                self.ui.detail_view = DetailView::Diagram;
                self.ui.error = None;
            }
            KeyCode::Char('o') if self.ui.detail_view == DetailView::Diagram => {
                self.open_diagram_source(terminal)?;
            }
            _ if self.ui.detail_view == DetailView::Diagram
                && self.ui.focus == crate::terminal::application::Focus::Flow
                && diagram_message(code).is_some() =>
            {
                if let Some(message) = diagram_message(code) {
                    self.ui.update(message);
                }
            }
            KeyCode::Enter
                if self.ui.detail_view == DetailView::Decisions && self.prompt_ready() =>
            {
                let selected = self.ui.questions.get(self.ui.decision_selected).cloned();
                self.reload_artifact()?;
                if selected.as_ref() == self.ui.questions.get(self.ui.decision_selected) {
                    self.ui.open_answer();
                } else {
                    self.ui.error =
                        Some("Decisions changed on disk. Select an updated question.".into());
                }
            }
            KeyCode::Char('S') if self.ui.detail_view == DetailView::Decisions => {
                self.submit_answers().await?
            }
            KeyCode::Up | KeyCode::Char('k')
                if self.ui.detail_view == DetailView::Decisions
                    && self.ui.focus == crate::terminal::application::Focus::Flow =>
            {
                self.ui.decision_selected = self.ui.decision_selected.saturating_sub(1);
                self.ui.flow_scroll = 0;
            }
            KeyCode::Down | KeyCode::Char('j')
                if self.ui.detail_view == DetailView::Decisions
                    && self.ui.focus == crate::terminal::application::Focus::Flow =>
            {
                self.ui.decision_selected =
                    (self.ui.decision_selected + 1).min(self.ui.questions.len().saturating_sub(1));
                self.ui.flow_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k')
                if self.ui.detail_view == DetailView::Changes
                    && self.ui.focus == crate::terminal::application::Focus::Flow =>
            {
                self.ui.update(Message::SelectPreviousChange);
                self.reload_change_diff();
            }
            KeyCode::Down | KeyCode::Char('j')
                if self.ui.detail_view == DetailView::Changes
                    && self.ui.focus == crate::terminal::application::Focus::Flow =>
            {
                self.ui.update(Message::SelectNextChange {
                    last: self.changes.len().saturating_sub(1),
                });
                self.reload_change_diff();
            }
            KeyCode::PageUp
                if self.ui.detail_view == DetailView::Changes
                    && self.ui.focus == crate::terminal::application::Focus::Flow =>
            {
                self.ui.update(Message::ScrollChangeDiff(-10));
            }
            KeyCode::PageDown
                if self.ui.detail_view == DetailView::Changes
                    && self.ui.focus == crate::terminal::application::Focus::Flow =>
            {
                self.ui.update(Message::ScrollChangeDiff(10));
            }
            KeyCode::Up => self.scroll(-1),
            KeyCode::Down => self.scroll(1),
            KeyCode::PageUp => self.scroll(-10),
            KeyCode::PageDown => self.scroll(10),
            KeyCode::Char('s')
                if matches!(self.ui.mode, Mode::Gate)
                    && self.run.as_ref().is_some_and(|run| {
                        run.cursor == self.ui.viewed_node
                            && run
                                .current()
                                .is_some_and(|node| node.status == NodeStatus::Pending)
                    }) =>
            {
                self.start_current().await?
            }
            KeyCode::Char('a') if self.gate_ready() => {
                if let Some(run) = self.run.as_mut() {
                    self.orchestrator.decide(run, Decision::Approve)?;
                }
                self.reload_artifact()?;
                if self.run.as_ref().and_then(Run::current).is_some() {
                    self.start_current().await?;
                }
            }
            KeyCode::Char('E') if self.running.is_none() => {
                if !open_next_evaluation_prompt(&mut self.ui, self.run.as_ref()) {
                    self.ui.error = Some("Select a completed or failed agent step with a completed evaluation after it.".into());
                }
            }
            KeyCode::Char('p' | 'r') if self.prompt_ready() => {
                if let Some(kind) = self.selected_prompt_kind() {
                    self.ui.open_prompt(kind);
                }
            }
            KeyCode::Char('e') if self.gate_ready() => self.edit(terminal)?,
            KeyCode::Char('d') if self.discuss_ready() => self.discuss(terminal)?,
            _ => {}
        }
        Ok(false)
    }

    fn gate_ready(&self) -> bool {
        matches!(self.ui.mode, Mode::Gate)
            && self
                .run
                .as_ref()
                .is_some_and(|run| run.cursor == self.ui.viewed_node)
            && self
                .run
                .as_ref()
                .and_then(Run::current)
                .is_some_and(|n| matches!(n.status, NodeStatus::Done | NodeStatus::Failed))
    }

    fn prompt_ready(&self) -> bool {
        matches!(self.ui.mode, Mode::Gate) && self.selected_prompt_kind().is_some()
    }

    fn selected_prompt_kind(&self) -> Option<PromptKind> {
        prompt_kind(self.run.as_ref(), self.ui.viewed_node)
    }

    fn discuss_ready(&self) -> bool {
        matches!(self.ui.mode, Mode::Gate)
            && self
                .run
                .as_ref()
                .and_then(|run| run.nodes.get(self.ui.viewed_node))
                .is_some_and(|node| {
                    node.command.is_none()
                        && node.session_id.is_some()
                        && matches!(node.status, NodeStatus::Done | NodeStatus::Failed)
                })
    }
    fn stop_running(&mut self) -> Result<()> {
        let Some(mut running) = self.running.take() else {
            return Ok(());
        };
        let _ = running.kill();
        self.close_inbox();
        let agent = self
            .run
            .as_ref()
            .and_then(Run::current)
            .map(|node| node.agent.clone())
            .unwrap_or_else(|| "agent".into());
        self.accept_event(Event::now(
            agent,
            EventKind::Failed {
                message: "stopped by operator".into(),
            },
        ))?;
        self.ui.error = None;
        Ok(())
    }
    /// Delete the selected run, then reload the list from disk, which stays canonical after a partial delete.
    /// A failed delete is shown on the list instead of closing miau.
    fn remove_selected(&mut self) -> Result<()> {
        let Some(listed) = self.runs.get(self.ui.selected) else {
            return Ok(());
        };
        let removal = self.repository.remove(&listed.id);
        self.runs = self.repository.list()?;
        self.ui.selected = self.ui.selected.min(self.runs.len().saturating_sub(1));
        self.ui.error = removal
            .err()
            .map(|error| format!("run not deleted completely: {error}"));
        Ok(())
    }
    fn finish_run(&mut self) -> Result<()> {
        let run = self.run.as_mut().ok_or_else(|| anyhow!("no run"))?;
        self.orchestrator.finish(run)?;
        if let Some(listed) = self.runs.iter_mut().find(|listed| listed.id == run.id) {
            listed.clone_from(run);
        }
        self.ui.error = None;
        self.reload_artifact()?;
        Ok(())
    }
    fn scroll(&mut self, delta: i16) {
        self.ui.update(Message::Scroll(delta));
    }
    fn edit(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        let run = self.run.as_mut().ok_or_else(|| anyhow!("no run"))?;
        self.orchestrator.decide(run, Decision::Edit)?;
        let node = run.current().ok_or_else(|| anyhow!("no node"))?;
        let path = self.repository.path(&run.id, &node.writes)?;
        let editor = std::env::var("EDITOR").unwrap_or_else(|_| "vi".into());
        let mut command = Command::new(editor);
        command.arg(path);
        let result = handoff::run(terminal, &mut command);
        self.run = Some(self.repository.load(&run.id)?);
        self.reload_artifact()?;
        self.refresh_working_tree_if_visible();
        result?;
        Ok(())
    }

    fn open_diagram_source(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    ) -> Result<()> {
        let Some(path) = self.diagram_source_path()? else {
            return Ok(());
        };
        let editor = std::env::var("EDITOR").unwrap_or_else(|_| "vi".into());
        let mut command = Command::new(editor);
        command.arg(path);
        let result = handoff::run(terminal, &mut command);
        self.reload_artifact()?;
        self.ui.detail_view = DetailView::Diagram;
        self.ui.error = if result?.success() {
            None
        } else {
            Some("Source editor exited unsuccessfully.".into())
        };
        Ok(())
    }

    fn diagram_source_path(&mut self) -> Result<Option<PathBuf>> {
        if self.running.is_some() {
            self.ui.error =
                Some("Source opening is available after the active process stops.".into());
            return Ok(None);
        }
        let selected_id = self.ui.diagram.selected_node().map(|node| node.id.clone());
        let selected = self.ui.diagram.selected_source().cloned();
        self.reload_artifact()?;
        self.ui.detail_view = DetailView::Diagram;
        let Some(source) = selected else {
            self.ui.error = Some("This node has no source reference.".into());
            return Ok(None);
        };
        if self.ui.diagram.selected_source() != Some(&source)
            || self.ui.diagram.selected_node().map(|node| &node.id) != selected_id.as_ref()
        {
            self.ui.error =
                Some("Diagram changed on disk. Review the source selection before opening.".into());
            return Ok(None);
        }
        let Some(run) = &self.run else {
            return Ok(None);
        };
        let path = match sources::ProjectSources.resolve(&run.project, &source) {
            Ok(path) => path,
            Err(error) => {
                self.ui.error = Some(format!(
                    "Cannot open {}:{}: {error}",
                    source.file, source.line
                ));
                return Ok(None);
            }
        };
        self.ui.error = None;
        Ok(Some(path))
    }
    fn discuss(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        let run = self.run.as_ref().ok_or_else(|| anyhow!("no run"))?;
        let node = run
            .nodes
            .get(self.ui.viewed_node)
            .ok_or_else(|| anyhow!("no node"))?;
        let session = node
            .session_id
            .as_ref()
            .ok_or_else(|| anyhow!("this node has no captured session"))?;
        let config = self
            .agents
            .get(&node.agent)
            .ok_or_else(|| anyhow!("agent not configured"))?;
        let mut command = Command::new(&config.bin);
        let args = if config.discuss_args.is_empty() {
            &config.resume_args
        } else {
            &config.discuss_args
        };
        command
            .args(args.iter().map(|a| a.replace("{session}", session)))
            .current_dir(&run.project);
        let handoff_result = handoff::run(terminal, &mut command);
        self.run = Some(self.repository.load(&run.id)?);
        self.reload_artifact()?;
        self.refresh_working_tree_if_visible();
        let status = handoff_result?;
        if !status.success() {
            self.ui.error = Some(format!(
                "discussion exited with {status}; review the artifact before continuing"
            ));
            return Ok(());
        }
        self.ui.error = None;
        self.ui.open_prompt(PromptKind::Discussion);
        Ok(())
    }

    /// Hands the terminal to an interactive shell while agent events keep
    /// flowing into state, so the agent never blocks on a full output pipe.
    async fn shell(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        let cwd = match &self.run {
            Some(run) => run.project.clone(),
            None => std::env::current_dir()?,
        };
        let mut failure = None;
        self.refresh_operator_requests();
        let status = match handoff::suspend(terminal).and_then(|()| {
            let operator = self
                .inbox
                .as_ref()
                .map(|inbox| (inbox.directory(), self.operator_requests.as_slice()));
            handoff::spawn_shell(terminal, &cwd, self.running.is_some(), operator)
        }) {
            Ok(mut child) => loop {
                match handoff::next_shell_wait(&mut child, &mut self.running).await {
                    handoff::ShellWait::Exited(status) => break status,
                    handoff::ShellWait::Agent(event) if failure.is_none() => {
                        let accepted = match event {
                            Some(event) => self.accept_event(event),
                            None => self.stream_closed(),
                        };
                        failure = accepted.err();
                    }
                    handoff::ShellWait::Agent(_) => {}
                }
            },
            Err(error) => Err(error),
        };
        let restored = handoff::restore(terminal);
        self.refresh_operator_requests();
        if self.run.is_some() {
            self.reload_artifact()?;
            self.refresh_working_tree_if_visible();
        }
        restored?;
        if let Some(error) = failure {
            return Err(error);
        }
        // An interactive shell exits with its last command's status, which is
        // not a failure of the handoff itself.
        status?;
        Ok(())
    }
}

async fn next_agent_event(running: &mut Option<RunningAgent>) -> Option<Event> {
    match running {
        Some(agent) => agent.events.recv().await,
        None => std::future::pending().await,
    }
}

pub async fn run(config: UiConfig) -> Result<()> {
    let mut app = App::load(config)?;
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;
    let result = event_loop(&mut terminal, &mut app).await;
    handoff::restore_stdio();
    terminal.show_cursor()?;
    result
}

async fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> Result<()> {
    let mut input = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        terminal.draw(|frame| draw(frame, app))?;
        tokio::select! {
            event = input.next() => if let Some(event) = event { match event? {
                TerminalEvent::Key(key) if key.kind == KeyEventKind::Press => if app.key(key, terminal).await? { break; },
                TerminalEvent::Paste(text) if !app.ui.help_open && app.ui.run_title_draft.is_some() => {
                    for character in text.chars().filter(|character| !character.is_control()) {
                        app.ui.update(Message::RunTitleInput(character));
                    }
                },
                TerminalEvent::Paste(text) if !app.ui.help_open && app.ui.reference_finder.is_some() => {
                    for character in text.chars().filter(|character| !character.is_control()) {
                        app.ui.update(Message::ReferenceFinderInput(character));
                    }
                },
                TerminalEvent::Paste(text) if !app.ui.help_open && matches!(app.ui.mode, Mode::Prompt(_)) => {
                    app.ui.update(Message::Paste(text));
                    app.save_answer()?;
                },
                TerminalEvent::Resize(_, _) | TerminalEvent::Paste(_) => {},
                _ => {}
            } },
            event = next_agent_event(&mut app.running) => match event { Some(event) => app.accept_event(event)?, None => app.stream_closed()? },
            _ = tick.tick() => {
                app.ui.update(Message::Tick);
                // The bell tells an operator who looks elsewhere that the agent waits.
                if app.ui.spinner == 0 && app.refresh_operator_requests() {
                    execute!(terminal.backend_mut(), Print('\u{7}'))?;
                }
            },
        }
    }
    Ok(())
}

fn draw(frame: &mut ratatui::Frame<'_>, app: &mut App) {
    let prompt = matches!(app.ui.mode, Mode::Prompt(_)).then_some(app.ui.prompt.as_str());
    let areas = if shows_run_list(&app.ui.mode) {
        layout::run_list_areas(frame.area())
    } else if app.ui.references_open {
        layout::reference_areas(frame.area(), prompt)
    } else {
        layout::areas(frame.area(), prompt)
    };
    if shows_run_list(&app.ui.mode) {
        flow::render_runs(
            frame,
            areas.flow,
            &app.runs,
            flow::RunSelection {
                index: app.ui.selected,
                id_query: &app.ui.run_id_query,
            },
            app.ui.focus,
            Utc::now(),
            &app.agents,
        );
        flow::render_run_summary(
            frame,
            areas.channel,
            app.runs.get(app.ui.selected),
            &app.agents,
        );
    } else {
        flow::render(
            frame,
            areas.flow,
            flow::FlowView {
                run: app.run.as_ref(),
                viewed_node: app.ui.viewed_node,
                artifact: &app.artifact,
                stream: &app.stream,
                scroll: app.ui.flow_scroll,
                focus: app.ui.focus,
                spinner: app.ui.spinner,
                activity: &app.agent_activity,
                detail_view: app.ui.detail_view,
                working_tree: flow::WorkingTreeView {
                    changes: &app.changes,
                    selected: app.ui.change_selected,
                    diff: &app.change_diff,
                    scroll: app.ui.change_scroll,
                    error: app.working_tree_error.as_deref(),
                },
                agents: &app.agents,
            },
        );
        if app.ui.detail_view == DetailView::Decisions {
            decisions::render(frame, areas.flow, &app.ui, app.run.as_ref());
        }
        if app.ui.detail_view == DetailView::Diagram {
            let step = app
                .run
                .as_ref()
                .and_then(|run| run.nodes.get(app.ui.viewed_node))
                .map_or("", |node| node.name.as_str());
            diagram::render(frame, areas.flow, &app.ui, step);
        }
        if app.ui.references_open {
            references::render(
                frame,
                areas.channel,
                app.run.as_ref(),
                &app.reference_artifact,
                &mut app.ui,
            );
        } else {
            channel::render(
                frame,
                areas.channel,
                app.run.as_ref(),
                app.ui.channel_scroll,
                app.ui.focus,
            );
        }
    }
    let help_view = help::HelpView {
        mode: &app.ui.mode,
        prompt_edit_mode: app.ui.prompt_edit_mode,
        detail_view: app.ui.detail_view,
        has_review: artifact_review(&app.artifact).is_some(),
        status: app
            .run
            .as_ref()
            .and_then(|run| run.nodes.get(app.ui.viewed_node).map(|node| node.status)),
        is_current: app
            .run
            .as_ref()
            .is_some_and(|run| run.cursor == app.ui.viewed_node),
        can_prompt: app.prompt_ready(),
        can_discuss: app.discuss_ready(),
        can_finish: can_finish(app.run.as_ref(), &app.ui.mode),
        error: if shows_error(
            &app.ui.mode,
            app.ui.detail_view,
            app.run
                .as_ref()
                .is_some_and(|run| run.cursor == app.ui.viewed_node),
        ) {
            app.ui.error.as_deref()
        } else {
            None
        },
        prompt: &app.ui.prompt,
        prompt_cursor: app.ui.prompt_cursor(),
        show_cursor: !app.ui.help_open,
    };
    help::render(frame, areas.help, &help_view);
    if matches!(app.ui.mode, Mode::Streaming)
        && help_view.error.is_none()
        && let Some(notice) = help::operator_request_text(&app.operator_requests)
    {
        help::render_operator_request(frame, areas.help, &notice);
    }
    if let Some(draft) = &app.ui.run_title_draft
        && matches!(app.ui.mode, Mode::RunList)
    {
        flow::render_run_title_editor(frame, areas.help, draft);
    }
    if let Some(editor) = &app.ui.step_editor
        && let Some(run) = app.step_run()
    {
        flow::render_step_editor(frame, run, editor, &app.agents);
    }
    if let Some(finder) = &app.ui.reference_finder {
        reference_finder::render(frame, finder);
    }
    if app.ui.help_open {
        help::render_popup(frame, &help_view, &mut app.ui.help_scroll);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        can_finish, confirmation_result_mode, handle_insert_prompt_key, handle_normal_prompt_key,
        prompt_kind, returns_to_document, returns_to_run_list,
    };
    use crate::{
        runs::domain::{Node, NodeStatus, Run},
        terminal::application::{
            Action, DetailView, Message, Mode, Model, PromptEditMode, PromptKind, StepSetting,
        },
    };
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn help_consumes_actions_and_restores_the_underlying_mode() {
        let mut model = Model::default();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert!(super::handle_help_key(&mut model, key(KeyCode::Char('?'))));
        assert!(model.help_open);
        assert!(super::handle_help_key(&mut model, key(KeyCode::Char('q'))));
        assert!(super::handle_help_key(&mut model, key(KeyCode::Esc)));
        assert!(!model.help_open);
        assert_eq!(model.mode, Mode::RunList);
    }

    #[test]
    fn question_mark_remains_text_in_insert_mode_but_f1_opens_help() {
        let mut model = Model::default();
        model.open_prompt(PromptKind::Initial);
        model.update(Message::EnterPromptInsertMode);
        assert!(!super::handle_help_key(
            &mut model,
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE)
        ));
        assert!(super::handle_help_key(
            &mut model,
            KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE)
        ));
    }

    #[test]
    fn reference_finder_keys_edit_the_query_and_question_mark_is_text() {
        let mut model = Model::default();
        model.update(Message::OpenReferenceFinder(Vec::new()));
        let question = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE);
        assert!(!super::handle_help_key(&mut model, question));
        assert_eq!(
            [
                super::reference_finder_message(question),
                super::reference_finder_message(KeyEvent::new(
                    KeyCode::Char('n'),
                    KeyModifiers::CONTROL
                )),
                super::reference_finder_message(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                super::reference_finder_message(KeyEvent::new(
                    KeyCode::Char('x'),
                    KeyModifiers::ALT
                )),
            ],
            [
                Some(Message::ReferenceFinderInput('?')),
                Some(Message::ReferenceFinderNext),
                Some(Message::CloseReferenceFinder),
                None,
            ]
        );
    }

    #[test]
    fn run_title_keys_treat_commands_as_text_and_esc_cancels() {
        let mut model = Model::default();
        model.update(Message::EditRunTitle(None));
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert!(!super::handle_help_key(&mut model, key(KeyCode::Char('?'))));
        assert_eq!(
            [
                super::run_title_message(key(KeyCode::Char('q'))),
                super::run_title_message(key(KeyCode::Backspace)),
                super::run_title_message(key(KeyCode::Esc)),
                super::run_title_message(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            ],
            [
                Some(Message::RunTitleInput('q')),
                Some(Message::RunTitleBackspace),
                Some(Message::CancelRunTitle),
                None,
            ]
        );
    }

    #[test]
    fn step_popup_keys_choose_actions_and_the_choice_list_moves_and_closes() {
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        assert_eq!(
            [
                KeyCode::Esc,
                KeyCode::Char('k'),
                KeyCode::Down,
                KeyCode::Char('a'),
                KeyCode::Enter,
                KeyCode::Char('e'),
                KeyCode::Char('s'),
                KeyCode::Char('x'),
            ]
            .map(|code| super::step_key(key(code))),
            [
                Some(super::StepKey::Close),
                Some(super::StepKey::Previous),
                Some(super::StepKey::Next),
                Some(super::StepKey::Agent),
                Some(super::StepKey::Choose(StepSetting::Model)),
                Some(super::StepKey::Choose(StepSetting::Effort)),
                Some(super::StepKey::Session),
                None,
            ]
        );
        assert_eq!(
            [
                KeyCode::Up,
                KeyCode::Char('k'),
                KeyCode::Down,
                KeyCode::Char('j'),
                KeyCode::Esc,
                KeyCode::Char('q'),
                KeyCode::Char('x'),
            ]
            .map(|code| super::choice_picker_message(key(code))),
            [
                Some(Message::SelectPreviousChoice),
                Some(Message::SelectPreviousChoice),
                Some(Message::SelectNextChoice),
                Some(Message::SelectNextChoice),
                Some(Message::CloseChoicePicker),
                Some(Message::CloseChoicePicker),
                None,
            ]
        );
    }

    #[test]
    fn m_opens_the_step_popup_on_the_run_list_and_at_a_decision() {
        assert_eq!(
            [
                Mode::RunList,
                Mode::Gate,
                Mode::Streaming,
                Mode::Prompt(PromptKind::Initial),
            ]
            .map(|mode| super::opens_step_editor(KeyCode::Char('m'), &mode)),
            [true, true, false, false]
        );
    }

    #[test]
    fn slash_opens_the_reference_finder_only_inside_a_run() {
        assert_eq!(
            [
                Mode::Gate,
                Mode::Streaming,
                Mode::RunList,
                Mode::Prompt(PromptKind::Initial)
            ]
            .map(|mode| super::opens_reference_finder(KeyCode::Char('/'), &mode)),
            [true, true, false, false]
        );
    }

    #[test]
    fn bang_opens_a_shell_outside_prompts_and_confirmations() {
        assert_eq!(
            [
                Mode::RunList,
                Mode::Gate,
                Mode::Streaming,
                Mode::Prompt(PromptKind::Initial),
                Mode::Confirm(Action::Stop),
            ]
            .map(|mode| super::opens_shell(KeyCode::Char('!'), &mode)),
            [true, true, true, false, false]
        );
        assert!(!super::opens_shell(KeyCode::Char('s'), &Mode::Gate));
    }

    #[test]
    fn b_returns_to_run_list_only_from_a_project_gate() {
        assert_eq!(
            (
                returns_to_run_list(KeyCode::Char('b'), &Mode::Gate),
                returns_to_run_list(KeyCode::Char('b'), &Mode::Streaming),
            ),
            (true, false)
        );
    }

    #[test]
    fn escape_returns_from_diagram_to_the_document_view() {
        assert!(returns_to_document(KeyCode::Esc, DetailView::Diagram));
        assert!(!returns_to_document(KeyCode::Esc, DetailView::Artifact));
        assert!(!returns_to_document(
            KeyCode::Backspace,
            DetailView::Diagram
        ));
    }

    #[test]
    fn finish_is_available_only_for_an_incomplete_run_at_a_gate() {
        let run = run_with_nodes(vec![node("plan", NodeStatus::Pending)]);
        let mut complete = run.clone();
        complete.cursor = complete.nodes.len();

        assert_eq!(
            (
                can_finish(Some(&run), &Mode::Gate),
                can_finish(Some(&run), &Mode::Streaming),
                can_finish(Some(&complete), &Mode::Gate),
            ),
            (true, false, false)
        );
    }

    #[test]
    fn d_asks_to_remove_a_run_only_on_a_run_list_with_runs() {
        assert_eq!(
            [
                (Mode::RunList, true),
                (Mode::RunList, false),
                (Mode::Gate, true),
                (Mode::Streaming, true),
            ]
            .map(|(mode, has_runs)| super::asks_to_remove_run(
                KeyCode::Char('d'),
                &mode,
                has_runs
            )),
            [true, false, false, false]
        );
    }

    #[test]
    fn run_removal_confirmation_keeps_the_run_list_visible() {
        assert_eq!(
            [
                Mode::RunList,
                Mode::Confirm(Action::Remove),
                Mode::Confirm(Action::Finish),
                Mode::Gate,
            ]
            .map(|mode| super::shows_run_list(&mode)),
            [true, true, false, false]
        );
    }

    #[test]
    fn the_run_list_shows_errors_and_a_project_shows_them_at_its_current_step() {
        assert_eq!(
            [
                (Mode::RunList, DetailView::Review, false),
                (Mode::Confirm(Action::Remove), DetailView::Review, false),
                (Mode::Gate, DetailView::Review, true),
                (Mode::Gate, DetailView::Diagram, false),
                (Mode::Gate, DetailView::Review, false),
            ]
            .map(|(mode, view, at_cursor)| super::shows_error(&mode, view, at_cursor)),
            [true, true, true, true, false]
        );
    }

    #[test]
    fn remove_confirmation_returns_to_the_run_list_either_way() {
        assert_eq!(
            [true, false].map(|confirmed| confirmation_result_mode(Action::Remove, confirmed)),
            [Some(Mode::RunList), Some(Mode::RunList)]
        );
    }

    #[test]
    fn confirming_finish_returns_to_the_gate() {
        assert_eq!(
            confirmation_result_mode(Action::Finish, true),
            Some(Mode::Gate)
        );
    }

    #[test]
    fn escape_and_ctrl_c_leave_prompt_insert_mode_without_changing_text() {
        for kind in [
            PromptKind::Initial,
            PromptKind::Revision,
            PromptKind::Answer,
            PromptKind::Discussion,
        ] {
            for key in [
                KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            ] {
                let mut model = Model::default();
                model.open_prompt(kind);
                model.update(Message::EnterPromptInsertMode);
                model.update(Message::Paste("draft".into()));
                let draft = model.prompt.clone();

                handle_insert_prompt_key(&mut model, key, 80);

                assert_eq!(
                    (model.mode, model.prompt_edit_mode, model.prompt.as_str()),
                    (Mode::Prompt(kind), PromptEditMode::Normal, draft.as_str())
                );
            }
        }
    }

    #[test]
    fn plain_c_is_inserted_in_prompt_insert_mode() {
        let mut model = Model::default();
        model.open_prompt(PromptKind::Initial);
        model.update(Message::EnterPromptInsertMode);

        handle_insert_prompt_key(
            &mut model,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
            80,
        );

        assert_eq!(
            (model.prompt_edit_mode, model.prompt.as_str()),
            (PromptEditMode::Insert, "c")
        );
    }

    #[test]
    fn vim_i_key_enters_prompt_insert_mode() {
        let mut model = Model::default();
        model.open_prompt(PromptKind::Initial);

        handle_normal_prompt_key(&mut model, KeyCode::Char('i'), 80);

        assert_eq!(model.prompt_edit_mode, PromptEditMode::Insert);
    }

    #[test]
    fn vim_uppercase_i_inserts_at_the_first_non_blank_character() {
        let mut model = Model::default();
        model.open_prompt(PromptKind::Initial);
        model.update(Message::EnterPromptInsertMode);
        for character in "  text".chars() {
            model.update(Message::Input(character));
        }
        model.update(Message::LeavePromptInsertMode);

        handle_normal_prompt_key(&mut model, KeyCode::Char('I'), 80);

        assert_eq!(
            (model.prompt_cursor(), model.prompt_edit_mode),
            (2, PromptEditMode::Insert)
        );
    }

    #[test]
    fn vim_o_opens_a_line_below_and_enters_insert_mode() {
        let mut model = prompt_model("one\ntwo\nthree");
        model.update(Message::MovePromptUp { width: 80 });

        handle_normal_prompt_key(&mut model, KeyCode::Char('o'), 80);

        assert_eq!(
            (
                model.prompt.as_str(),
                model.prompt_cursor(),
                model.prompt_edit_mode,
            ),
            ("one\ntwo\n\nthree", 8, PromptEditMode::Insert)
        );
    }

    #[test]
    fn vim_uppercase_o_opens_a_line_above_and_enters_insert_mode() {
        let mut model = prompt_model("one\ntwo\nthree");
        model.update(Message::MovePromptUp { width: 80 });

        handle_normal_prompt_key(&mut model, KeyCode::Char('O'), 80);

        assert_eq!(
            (
                model.prompt.as_str(),
                model.prompt_cursor(),
                model.prompt_edit_mode,
            ),
            ("one\n\ntwo\nthree", 4, PromptEditMode::Insert)
        );
    }

    #[test]
    fn vim_h_and_x_keys_delete_the_previous_prompt_character() {
        let mut model = Model::default();
        model.open_prompt(PromptKind::Initial);
        model.update(Message::EnterPromptInsertMode);
        model.update(Message::Input('a'));
        model.update(Message::Input('b'));
        model.update(Message::LeavePromptInsertMode);

        handle_normal_prompt_key(&mut model, KeyCode::Char('h'), 80);
        handle_normal_prompt_key(&mut model, KeyCode::Char('x'), 80);

        assert_eq!(model.prompt, "b");
    }

    #[test]
    fn vim_gg_and_uppercase_g_move_to_document_boundaries() {
        let mut model = Model::default();
        model.open_prompt(PromptKind::Initial);
        model.update(Message::EnterPromptInsertMode);
        for character in "some words".chars() {
            model.update(Message::Input(character));
        }
        model.update(Message::LeavePromptInsertMode);

        handle_normal_prompt_key(&mut model, KeyCode::Char('g'), 80);
        handle_normal_prompt_key(&mut model, KeyCode::Char('g'), 80);
        let after_gg = model.prompt_cursor();
        handle_normal_prompt_key(&mut model, KeyCode::Char('G'), 80);

        assert_eq!((after_gg, model.prompt_cursor()), (0, "some words".len()));
    }

    #[test]
    fn vim_diw_deletes_the_word_under_the_cursor() {
        let mut model = prompt_model("one two");

        for key in ['d', 'i', 'w'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(model.prompt, "one ");
    }

    #[test]
    fn vim_ciw_removes_the_word_and_enters_insert_mode() {
        let mut model = prompt_model("one two");

        for key in ['c', 'i', 'w'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(
            (model.prompt.as_str(), model.prompt_edit_mode),
            ("one ", PromptEditMode::Insert)
        );
    }

    #[test]
    fn vim_daw_deletes_the_word_and_its_adjacent_space() {
        let mut model = prompt_model("one two");

        for key in ['d', 'a', 'w'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(model.prompt, "one");
    }

    #[test]
    fn vim_caw_deletes_around_the_word_and_enters_insert_mode() {
        let mut model = prompt_model("one two");

        for key in ['c', 'a', 'w'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(
            (model.prompt.as_str(), model.prompt_edit_mode),
            ("one", PromptEditMode::Insert)
        );
    }

    #[test]
    fn vim_di_uppercase_w_uses_a_whitespace_delimited_word() {
        let mut model = prompt_model("one.two");

        for key in ['d', 'i', 'W'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(model.prompt, "");
    }

    #[test]
    fn vim_dd_deletes_the_current_line_and_p_pastes_it_below() {
        let mut model = prompt_model("one\ntwo\nthree");
        model.update(Message::MovePromptUp { width: 80 });

        for key in ['d', 'd', 'p'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(model.prompt, "one\nthree\ntwo");
    }

    #[test]
    fn vim_uppercase_d_deletes_from_the_cursor_through_the_line_end() {
        let mut model = prompt_model("one two\nthree");
        model.update(Message::MovePromptToStart);
        for _ in 0..4 {
            model.update(Message::MovePromptRight);
        }

        handle_normal_prompt_key(&mut model, KeyCode::Char('D'), 80);

        assert_eq!(model.prompt, "one \nthree");
    }

    #[test]
    fn vim_yy_yanks_the_current_line_and_p_pastes_it_below() {
        let mut model = prompt_model("one\ntwo");
        model.update(Message::MovePromptUp { width: 80 });

        for key in ['y', 'y', 'p'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(model.prompt, "one\none\ntwo");
    }

    #[test]
    fn vim_uppercase_y_yanks_the_current_line() {
        let mut model = prompt_model("one\ntwo");
        model.update(Message::MovePromptUp { width: 80 });

        for key in ['Y', 'p'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(model.prompt, "one\none\ntwo");
    }

    #[test]
    fn vim_yiw_yanks_the_word_under_the_cursor() {
        let mut model = prompt_model("one two");

        for key in ['y', 'i', 'w', 'p'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(model.prompt, "one twotwo");
    }

    #[test]
    fn escape_cancels_a_pending_operator_without_closing_the_prompt() {
        let mut model = prompt_model("one two");

        handle_normal_prompt_key(&mut model, KeyCode::Char('d'), 80);
        handle_normal_prompt_key(&mut model, KeyCode::Esc, 80);

        assert_eq!(model.mode, Mode::Prompt(PromptKind::Initial));
    }

    #[test]
    fn invalid_text_object_sequence_does_not_execute_the_last_key() {
        let mut model = prompt_model("one two");

        for key in ['d', 'i', 'x'] {
            handle_normal_prompt_key(&mut model, KeyCode::Char(key), 80);
        }

        assert_eq!(model.prompt, "one two");
    }

    fn prompt_model(prompt: &str) -> Model {
        let mut model = Model::default();
        model.open_prompt(PromptKind::Initial);
        model.update(Message::EnterPromptInsertMode);
        for character in prompt.chars() {
            model.update(Message::Input(character));
        }
        model.update(Message::LeavePromptInsertMode);
        model
    }

    #[test]
    fn completed_historical_agent_accepts_a_revision_prompt() {
        let run = run_with_nodes(vec![
            node("plan", NodeStatus::Done),
            node("build", NodeStatus::Pending),
        ]);

        assert_eq!(prompt_kind(Some(&run), 0), Some(PromptKind::Revision));
    }

    #[test]
    fn future_pending_agent_cannot_be_prompted_out_of_order() {
        let run = run_with_nodes(vec![
            node("plan", NodeStatus::Pending),
            node("build", NodeStatus::Pending),
        ]);

        assert_eq!(prompt_kind(Some(&run), 1), None);
    }

    #[test]
    fn next_evaluation_opens_an_editable_revision_without_advancing() {
        let run = run_with_nodes(vec![
            node("plan", NodeStatus::Done),
            node("critique", NodeStatus::Done),
        ]);
        let mut model = Model::default();
        model.mode = Mode::Gate;

        assert!(super::open_next_evaluation_prompt(&mut model, Some(&run)));
        assert_eq!(model.mode, Mode::Prompt(PromptKind::Revision));
        assert!(
            model.prompt.contains("findings of critique"),
            "{}",
            model.prompt
        );
        assert_eq!(run.nodes[0].status, NodeStatus::Done);
        assert!(
            matches!(model.submit_prompt(), Some(crate::terminal::application::SubmittedPrompt::Revision(note)) if note.contains("complete updated artifact"))
        );
    }

    #[test]
    fn fix_request_names_the_review_that_waits_for_a_decision() {
        let mut run = run_with_nodes(vec![
            node("implement", NodeStatus::Done),
            node("review-functionality", NodeStatus::Done),
            node("review-architecture", NodeStatus::Done),
        ]);
        for (step, role) in [(1, "functional-reviewer"), (2, "architecture-reviewer")] {
            run.nodes[step].role = role.into();
        }
        run.cursor = 2;
        let mut model = Model::default();
        model.mode = Mode::Gate;

        assert!(super::open_next_evaluation_prompt(&mut model, Some(&run)));
        assert!(
            model.prompt.contains("review-architecture"),
            "{}",
            model.prompt
        );
        assert!(!model.prompt.contains("review-functionality"));
    }

    #[test]
    fn next_evaluation_requires_a_finished_following_step_and_an_idle_agent() {
        for statuses in [
            vec![NodeStatus::Done],
            vec![NodeStatus::Done, NodeStatus::Pending],
            vec![NodeStatus::Done, NodeStatus::Failed],
            vec![NodeStatus::Pending, NodeStatus::Done],
            vec![NodeStatus::Done, NodeStatus::Done, NodeStatus::Running],
        ] {
            let run = run_with_nodes(
                statuses
                    .into_iter()
                    .map(|status| node("step", status))
                    .collect(),
            );
            let mut model = Model::default();
            model.mode = Mode::Gate;
            assert!(!super::open_next_evaluation_prompt(&mut model, Some(&run)));
            assert_eq!(model.mode, Mode::Gate);
        }
    }

    fn run_with_nodes(nodes: Vec<Node>) -> Run {
        Run {
            id: "001".into(),
            title: None,
            project: ".".into(),
            spec: None,
            nodes,
            cursor: 0,
            channel: vec![],
            created_at: Utc::now(),
            rework: Default::default(),
        }
    }

    fn node(name: &str, status: NodeStatus) -> Node {
        Node {
            name: name.into(),
            agent: "agent".into(),
            role: "role".into(),
            writes: format!("{name}.md"),
            status,
            session_id: None,
            session_group: None,
            duration: None,
            attempts: u32::from(status != NodeStatus::Pending),
            command: None,
            skip_if_no_python_changes: false,
            model: None,
            effort: None,
        }
    }
}
