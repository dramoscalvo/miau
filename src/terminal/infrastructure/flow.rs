//! Run flow and artifact views.

use std::{collections::HashMap, path::Path};

use super::pane;
use crate::{
    execution::application::AgentConfig,
    runs::domain::{Node, NodeStatus, Run},
    terminal::application::{
        ChoicePicker, DetailView, Focus, StepEditor, StepSetting, artifact_review, matching_run,
    },
    workflow::domain::{WorkingTreeChange, WorkingTreeChangeKind},
};
use chrono::{DateTime, Utc};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Style, Stylize},
    text::{Line, Span},
    widgets::{Clear, List, ListItem, ListState, Paragraph, Wrap},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(crate) fn node_status_label(status: NodeStatus, complete: bool) -> &'static str {
    match (status, complete) {
        (NodeStatus::Done, true) => "Complete",
        (NodeStatus::Pending, _) => "Ready",
        (NodeStatus::Running, _) => "Working",
        (NodeStatus::Done, false) => "Waiting for you",
        (NodeStatus::Failed, _) => "Needs attention",
        (NodeStatus::Skipped, _) => "Skipped",
    }
}

fn spinner_frame(spinner: usize) -> &'static str {
    ["⠋", "⠙", "⠹", "⠸"].get(spinner).copied().unwrap_or("⠋")
}

fn detail_title(
    status: Option<NodeStatus>,
    complete: bool,
    activity: &str,
    spinner: usize,
) -> String {
    match (status, complete) {
        (Some(NodeStatus::Running), _) => {
            let spinner = spinner_frame(spinner);
            format!(" Working {spinner} · {activity} ")
        }
        (Some(NodeStatus::Done), true) => " Artifact · complete ".into(),
        (Some(NodeStatus::Done), false) => " Artifact · waiting for you ".into(),
        (Some(NodeStatus::Failed), _) => " Agent output · needs attention ".into(),
        _ => " Artifact ".into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunStatus {
    Ready,
    Working,
    Waiting,
    NeedsAttention,
    Complete,
}

impl RunStatus {
    fn for_run(run: &Run) -> Self {
        match run.current().map(|node| node.status) {
            Some(NodeStatus::Pending | NodeStatus::Skipped) => Self::Ready,
            Some(NodeStatus::Running) => Self::Working,
            Some(NodeStatus::Done) => Self::Waiting,
            Some(NodeStatus::Failed) => Self::NeedsAttention,
            None => Self::Complete,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Working => "Working",
            Self::Waiting => "Waiting for you",
            Self::NeedsAttention => "Needs attention",
            Self::Complete => "Complete",
        }
    }

    fn marker(self) -> &'static str {
        match self {
            Self::Ready => "○",
            Self::Working => "●",
            Self::Waiting => "◆",
            Self::NeedsAttention => "!",
            Self::Complete => "✓",
        }
    }

    fn style(self) -> Style {
        match self {
            Self::Ready => Style::default().dim(),
            Self::Working => Style::default().cyan(),
            Self::Waiting => Style::default().yellow(),
            Self::NeedsAttention => Style::default().red().bold(),
            Self::Complete => Style::default().green(),
        }
    }
}

fn project_name(project: &Path) -> String {
    project
        .file_name()
        .filter(|name| !name.is_empty())
        .map_or_else(
            || project.display().to_string(),
            |name| name.to_string_lossy().into(),
        )
}

fn completed_nodes(run: &Run) -> usize {
    run.nodes
        .iter()
        .filter(|node| matches!(node.status, NodeStatus::Done | NodeStatus::Skipped))
        .count()
}

/// The model a step uses: its own choice, else the configured model of its agent.
fn step_model<'a>(node: &'a Node, agents: &'a HashMap<String, AgentConfig>) -> Option<&'a str> {
    node.model
        .as_deref()
        .or_else(|| agents.get(&node.agent).and_then(AgentConfig::model))
}

/// The effort a step uses, as a label: its own choice, else the configured effort of its agent.
fn step_effort(node: &Node, agents: &HashMap<String, AgentConfig>) -> Option<String> {
    node.effort
        .as_deref()
        .or_else(|| agents.get(&node.agent).and_then(AgentConfig::effort))
        .map(|effort| format!("{effort} effort"))
}

fn node_agent_label(node: &Node, agents: &HashMap<String, AgentConfig>) -> String {
    let mut parts = vec![node.name.clone(), node.agent.clone()];
    parts.extend(step_model(node, agents).map(str::to_owned));
    parts.extend(step_effort(node, agents));
    parts.join(" · ")
}

fn node_status_style(status: NodeStatus, complete: bool) -> Style {
    match (status, complete) {
        (NodeStatus::Done, true) => Style::default().green(),
        (NodeStatus::Pending, _) => Style::default().dim(),
        (NodeStatus::Running, _) => Style::default().cyan(),
        (NodeStatus::Done, false) => Style::default().yellow(),
        (NodeStatus::Failed, _) => Style::default().red().bold(),
        (NodeStatus::Skipped, _) => Style::default().dark_gray(),
    }
}

fn field_line(label: &'static str, value: String) -> Line<'static> {
    Line::from(vec![label.cyan().bold(), value.into()])
}

fn last_activity_at(run: &Run) -> DateTime<Utc> {
    run.channel
        .iter()
        .map(|entry| entry.at)
        .max()
        .unwrap_or(run.created_at)
}

fn relative_age(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = now.signed_duration_since(at).num_seconds().max(0);
    if seconds < 60 {
        "now".into()
    } else if seconds < 3_600 {
        format!("{}m ago", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h ago", seconds / 3_600)
    } else {
        format!("{}d ago", seconds / 86_400)
    }
}

/// The highlighted run and any run ID typed to jump to one.
#[derive(Clone, Copy)]
pub struct RunSelection<'a> {
    pub index: usize,
    pub id_query: &'a str,
}

pub fn render_runs(
    frame: &mut Frame<'_>,
    area: Rect,
    runs: &[Run],
    selection: RunSelection<'_>,
    focus: Focus,
    now: DateTime<Utc>,
    agents: &HashMap<String, AgentConfig>,
) {
    if runs.is_empty() {
        render_empty_runs(frame, area, focus);
        return;
    }

    let items = runs
        .iter()
        .enumerate()
        .map(|(index, run)| {
            let status = RunStatus::for_run(run);
            let current = run.current().map_or_else(
                || "workflow complete".into(),
                |node| node_agent_label(node, agents),
            );
            let mut heading = vec![
                Span::styled(format!("{} ", status.marker()), status.style()),
                Span::styled(format!("{}  ", status.label()), status.style()),
                Span::from(format!("{}  ", run.id)).cyan().bold(),
            ];
            if let Some(title) = &run.title {
                heading.push(Span::from(format!("{title}  ")).bold());
            }
            heading.push(Span::from(format!("{}  ", project_name(&run.project))).magenta());
            let heading = Line::from(heading);
            let detail = Line::from(vec![
                Span::raw("  "),
                Span::styled(current, Style::default().bold()),
                Span::from(format!(
                    "  {}/{} · {}",
                    completed_nodes(run),
                    run.nodes.len(),
                    relative_age(last_activity_at(run), now)
                ))
                .dark_gray(),
            ]);
            ListItem::new(vec![heading, detail]).style(if index == selection.index {
                Style::default().on_dark_gray().bold()
            } else {
                Style::default()
            })
        })
        .collect::<Vec<_>>();
    let title = runs_title(runs, selection.id_query);
    let mut state = ListState::default().with_selected(Some(selection.index));
    frame.render_stateful_widget(
        List::new(items).block(pane::block(&title, focus == Focus::Flow)),
        area,
        &mut state,
    );
}

/// One-line editor for the selected run's title, drawn over the bottom bar.
pub fn render_run_title_editor(frame: &mut Frame<'_>, area: Rect, draft: &str) {
    render_line_editor(frame, area, ("Title: ", draft), "  Enter save · Esc cancel");
}

/// Popup with the agent, model, effort, and session of each step of `run`.
pub fn render_step_editor(
    frame: &mut Frame<'_>,
    run: &Run,
    editor: &StepEditor,
    agents: &HashMap<String, AgentConfig>,
) {
    let screen = frame.area();
    let width = screen.width.min(96);
    let rows = u16::try_from(run.nodes.len()).unwrap_or(u16::MAX);
    let height = rows
        .saturating_add(4)
        .min(screen.height.saturating_sub(2))
        .max(3);
    let area = Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    let title = format!(" Steps · run {} ", run.id);
    let block = pane::block(&title, true).title_bottom(
        " ↑↓ step · a agent · m model · e effort · s session · Esc close "
            .dim()
            .into_centered_line(),
    );
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let [list, footer] = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(inner);
    let name_width = run
        .nodes
        .iter()
        .map(|node| node.name.width())
        .max()
        .unwrap_or(0);
    let items: Vec<_> = run
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| {
            ListItem::new(step_row(run, index, name_width, agents)).style(if node.has_started() {
                Style::default().dim()
            } else {
                Style::default()
            })
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(editor.selected));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_style(Style::default().reversed())
            .highlight_symbol("> "),
        list,
        &mut state,
    );
    if let Some(error) = &editor.error {
        frame.render_widget(Paragraph::new(error.as_str()).red(), footer);
    }
    if let (Some(picker), Some(node)) = (&editor.picker, run.nodes.get(editor.selected)) {
        let configured = agents
            .get(&node.agent)
            .and_then(|agent| match picker.setting {
                StepSetting::Model => agent.model(),
                StepSetting::Effort => agent.effort(),
            });
        render_choice_picker(frame, area, (&node.name, configured), picker);
    }
}

/// List of models or effort levels for the step `name`, centred over the step popup in `over`.
fn render_choice_picker(
    frame: &mut Frame<'_>,
    over: Rect,
    (name, configured): (&str, Option<&str>),
    picker: &ChoicePicker,
) {
    let setting = match picker.setting {
        StepSetting::Model => "model",
        StepSetting::Effort => "effort",
    };
    let hint = format!(" ↑↓ {setting} · Enter choose · Esc cancel ");
    let labels: Vec<String> = picker
        .choices
        .iter()
        .map(|choice| {
            if Some(choice.as_str()) == configured {
                format!("{choice} (default)")
            } else {
                choice.clone()
            }
        })
        .collect();
    let widest = labels.iter().map(|label| label.width()).max().unwrap_or(0);
    let width = u16::try_from((widest + 6).max(hint.width() + 2))
        .unwrap_or(u16::MAX)
        .min(frame.area().width);
    let height = u16::try_from(labels.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .min(frame.area().height);
    let area = Rect::new(
        over.x + over.width.saturating_sub(width) / 2,
        over.y + over.height.saturating_sub(height) / 2,
        width,
        height,
    )
    .intersection(frame.area());
    let title = match picker.setting {
        StepSetting::Model => format!(" Model · {name} "),
        StepSetting::Effort => format!(" Effort · {name} "),
    };
    let block = pane::block(&title, true).title_bottom(hint.dim().into_centered_line());
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let mut state = ListState::default().with_selected(Some(picker.selected));
    frame.render_stateful_widget(
        List::new(labels)
            .highlight_style(Style::default().reversed())
            .highlight_symbol("> "),
        inner,
        &mut state,
    );
}

fn step_row(
    run: &Run,
    index: usize,
    name_width: usize,
    agents: &HashMap<String, AgentConfig>,
) -> Line<'static> {
    let node = &run.nodes[index];
    let name = format!(
        "{}{}  ",
        node.name,
        " ".repeat(name_width - node.name.width())
    );
    if node.command.is_some() {
        return Line::from(vec![Span::from(name).bold(), "command".dark_gray()]);
    }
    let mut parts = vec![node.agent.clone()];
    parts.extend(step_model(node, agents).map(str::to_owned));
    parts.extend(step_effort(node, agents));
    parts.push(run.session_source(index).map_or_else(
        || "new session".to_owned(),
        |source| format!("continues {}", run.nodes[source].name),
    ));
    if node.has_started() {
        parts.push("started".into());
    }
    Line::from(vec![Span::from(name).bold(), Span::from(parts.join(" · "))])
}

/// Draw `label` and the end of `text` that fits before `hint`, with the cursor after the text.
fn render_line_editor(frame: &mut Frame<'_>, area: Rect, (label, text): (&str, &str), hint: &str) {
    let room = usize::from(area.width)
        .saturating_sub(label.width() + hint.width() + 1)
        .max(1);
    let visible = tail_by_width(text, room);
    let cursor = area
        .x
        .saturating_add(u16::try_from(label.width() + visible.width()).unwrap_or(u16::MAX));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            label.to_owned().cyan().bold(),
            Span::from(visible),
            Span::from(" "),
            hint.to_owned().dark_gray(),
        ])),
        area,
    );
    if cursor < area.right() {
        frame.set_cursor_position((cursor, area.y));
    }
}

/// The longest suffix of `text` that fits in `width` terminal cells.
fn tail_by_width(text: &str, width: usize) -> String {
    let mut used = 0;
    let mut tail: Vec<char> = text
        .chars()
        .rev()
        .take_while(|character| {
            used += character.width().unwrap_or(0);
            used <= width
        })
        .collect();
    tail.reverse();
    tail.into_iter().collect()
}

/// The run list title, which echoes a typed run ID and whether it matches a run.
fn runs_title(runs: &[Run], run_id_query: &str) -> String {
    if run_id_query.is_empty() {
        return " Runs ".into();
    }
    let ids = runs.iter().map(|run| run.id.as_str());
    if matching_run(ids, run_id_query).is_some() {
        format!(" Runs · open #{run_id_query} (Enter) ")
    } else {
        format!(" Runs · no run #{run_id_query} ")
    }
}

fn render_empty_runs(frame: &mut Frame<'_>, area: Rect, focus: Focus) {
    let block = pane::block(" Runs ", focus == Focus::Flow);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 49 || inner.height < 12 {
        frame.render_widget(
            Paragraph::new("No runs yet — press n to create one").style(Style::default().dim()),
            inner,
        );
        return;
    }

    let lines = vec![
        Line::from("▄█▄       ▄█▄").magenta().bold(),
        Line::from("███▄     ▄███").magenta().bold(),
        Line::from("█████████████").magenta().bold(),
        Line::from("███ ▀███▀ ███").magenta().bold(),
        Line::from("███   ▄   ███").magenta().bold(),
        Line::from("▀███▄▀▀▀▄███▀").magenta().bold(),
        Line::from("  ▀███████▀").magenta().bold(),
        Line::default(),
        Line::from("miau").cyan().bold(),
        Line::from("one agent at a time · you decide what happens next").dim(),
        Line::default(),
        Line::from("No runs yet — press n to create one").dim(),
    ];
    let height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let [_, art, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(height),
        Constraint::Fill(1),
    ])
    .areas(inner);
    frame.render_widget(Paragraph::new(lines).centered(), art);
}

fn next_action(run: &Run) -> String {
    match run.current() {
        Some(node) => match node.status {
            NodeStatus::Pending | NodeStatus::Skipped => format!("Start {}", node.name),
            NodeStatus::Running => format!("Wait for {}", node.name),
            NodeStatus::Done => format!("Review {} artifact", node.name),
            NodeStatus::Failed => format!("Resolve {} failure", node.name),
        },
        None => "Workflow complete".into(),
    }
}

pub fn render_run_summary(
    frame: &mut Frame<'_>,
    area: Rect,
    run: Option<&Run>,
    agents: &HashMap<String, AgentConfig>,
) {
    let Some(run) = run else {
        frame.render_widget(
            Paragraph::new("Select a run to inspect it")
                .style(Style::default().dim())
                .block(pane::block(" Selected run ", false)),
            area,
        );
        return;
    };

    let status = RunStatus::for_run(run);
    let mut lines = vec![
        Line::from(Span::styled(status.label(), status.style())),
        Line::default(),
    ];
    if let Some(title) = &run.title {
        lines.push(field_line("Title: ", title.clone()));
    }
    lines.extend([field_line(
        "Run ",
        format!("{} · {}", run.id, project_name(&run.project)),
    )]);
    if let Some(node) = run.current() {
        lines.push(field_line("Current: ", node_agent_label(node, agents)));
    }
    lines.push(field_line(
        "Progress: ",
        format!("{}/{} complete", completed_nodes(run), run.nodes.len()),
    ));
    if let Some(node) = run.current() {
        let duration = node
            .duration
            .map(|duration| format!(" · Duration: {:.1}s", duration.as_secs_f64()))
            .unwrap_or_default();
        lines.push(field_line(
            "Attempts: ",
            format!("{}{duration}", node.attempts),
        ));
    }
    lines.extend([
        Line::default(),
        Line::from(vec![
            "Next: ".cyan().bold(),
            Span::from(next_action(run)).yellow().bold(),
        ]),
    ]);

    if !run.channel.is_empty() {
        lines.extend([
            Line::default(),
            Line::from("Latest activity".magenta().bold()),
        ]);
        for entry in run.channel.iter().rev().take(2).rev() {
            let route = entry
                .to
                .as_ref()
                .map_or_else(|| entry.from.clone(), |to| format!("{} → {to}", entry.from));
            lines.push(Line::from(vec![
                Span::from(format!("{} ", entry.at.format("%H:%M"))).dark_gray(),
                Span::from(route).cyan().bold(),
            ]));
            lines.push(Line::from(entry.summary.as_str()).gray());
        }
    }

    frame.render_widget(
        Paragraph::new(lines)
            .block(pane::block(" Selected run ", false))
            .wrap(Wrap { trim: true }),
        area,
    );
}

pub struct FlowView<'a> {
    pub run: Option<&'a Run>,
    pub viewed_node: usize,
    pub artifact: &'a str,
    pub stream: &'a [String],
    pub scroll: u16,
    pub focus: Focus,
    pub spinner: usize,
    pub activity: &'a str,
    pub detail_view: DetailView,
    pub working_tree: WorkingTreeView<'a>,
    pub agents: &'a HashMap<String, AgentConfig>,
}

pub struct WorkingTreeView<'a> {
    pub changes: &'a [WorkingTreeChange],
    pub selected: usize,
    pub diff: &'a str,
    pub scroll: u16,
    pub error: Option<&'a str>,
}

impl WorkingTreeView<'_> {
    #[cfg(test)]
    fn empty() -> Self {
        Self {
            changes: &[],
            selected: 0,
            diff: "",
            scroll: 0,
            error: None,
        }
    }
}

fn gate_guidance(run: &Run, viewed_node: usize) -> String {
    let Some(node) = run.nodes.get(viewed_node) else {
        return String::new();
    };
    if !matches!(node.status, NodeStatus::Done | NodeStatus::Failed) {
        return String::new();
    }
    let check = if node.status == NodeStatus::Failed {
        "This step failed. Inspect the error and any partial changes before deciding."
    } else {
        match node.role.as_str() {
            "planner" => "Check the approach, scope, and acceptance cases.",
            "implementer" => {
                "Inspect the code changes and verification results against the accepted plan."
            }
            _ if node.is_evaluation() => {
                "Check findings and evidence; decide which issues need changes before continuing."
            }
            _ => "Check the result, unresolved issues, and verification evidence.",
        }
    };
    let mut guidance = format!("{}: {check}\n", node.name);
    if viewed_node == run.cursor {
        let next = run
            .nodes
            .iter()
            .skip(run.cursor + 1)
            .find(|node| node.status != NodeStatus::Skipped);
        guidance.push_str(&next.map_or_else(
            || "a approve & continue: complete the workflow. ".to_owned(),
            |next| format!("a approve & continue: start {}. ", next.name),
        ));
    }
    if node.command.is_none() {
        let return_to = run
            .evaluation_of(viewed_node)
            .filter(|&evaluation| evaluation > viewed_node + 1)
            .and_then(|evaluation| run.nodes.get(evaluation));
        guidance.push_str(&if viewed_node == run.cursor {
            "r request changes: revise with your feedback. ".to_owned()
        } else if let Some(review) = return_to {
            format!(
                "r request changes: revisits this step; approval returns to {}. ",
                review.name
            )
        } else {
            "r request changes: revisits this step; later steps will be offered again. ".to_owned()
        });
        if node.session_id.is_some() {
            guidance.push_str("d discuss: clarify, then update. ");
        }
    }
    if viewed_node == run.cursor {
        guidance.push_str("\ne edit artifact: document only; saving keeps this gate open.");
    }
    guidance
}

/// One row for each step: name, agent, model, effort, session, status, and duration, in aligned
/// columns.
fn flow_rows(
    run: &Run,
    (viewed_node, spinner): (usize, usize),
    agents: &HashMap<String, AgentConfig>,
) -> Vec<ListItem<'static>> {
    let columns: Vec<[String; 5]> = run
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| {
            let (model, effort, session) = if node.command.is_some() {
                (String::new(), String::new(), String::new())
            } else {
                (
                    step_model(node, agents).unwrap_or_default().to_owned(),
                    step_effort(node, agents).unwrap_or_default(),
                    run.session_source(index).map_or_else(
                        || "new session".to_owned(),
                        |source| format!("continues {}", run.nodes[source].name),
                    ),
                )
            };
            [
                node.name.clone(),
                node.agent.clone(),
                model,
                effort,
                session,
            ]
        })
        .collect();
    let widths: [usize; 5] = std::array::from_fn(|column| {
        columns
            .iter()
            .map(|row| row[column].width())
            .max()
            .unwrap_or(0)
    });
    let pad = |text: &str, column: usize| match widths[column] {
        0 => String::new(),
        width => format!("{text}{}  ", " ".repeat(width - text.width())),
    };
    run.nodes
        .iter()
        .zip(&columns)
        .enumerate()
        .map(|(index, (node, [name, agent, model, effort, session]))| {
            let complete = index < run.cursor;
            let status_style = node_status_style(node.status, complete);
            let marker = if index == run.cursor {
                Span::from("> ").yellow().bold()
            } else {
                Span::from("  ").dim()
            };
            let spinner = if node.status == NodeStatus::Running {
                format!(" {}", spinner_frame(spinner))
            } else {
                String::new()
            };
            let duration = node
                .duration
                .map(|duration| format!(" {:.1}s", duration.as_secs_f64()))
                .unwrap_or_default();
            ListItem::new(Line::from(vec![
                marker,
                Span::from(pad(name, 0)).bold(),
                Span::from(pad(agent, 1)).magenta(),
                Span::from(pad(model, 2)).magenta(),
                Span::from(pad(effort, 3)).magenta(),
                Span::from(pad(session, 4)).dark_gray(),
                Span::styled(
                    if complete && run.is_outdated(index) {
                        "Before rework"
                    } else {
                        node_status_label(node.status, complete)
                    },
                    status_style,
                ),
                Span::styled(spinner, status_style),
                Span::from(duration).dark_gray(),
            ]))
            .style(if index == viewed_node {
                Style::default().on_dark_gray()
            } else {
                Style::default()
            })
        })
        .collect()
}

pub fn render(frame: &mut Frame<'_>, area: Rect, view: FlowView<'_>) {
    let FlowView {
        run,
        viewed_node,
        artifact,
        stream,
        scroll,
        focus,
        spinner,
        activity,
        detail_view,
        working_tree,
        agents,
    } = view;
    let [nodes_area, artifact_area] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(9), Constraint::Min(1)])
        .areas(area);
    let items = run
        .map(|run| flow_rows(run, (viewed_node, spinner), agents))
        .unwrap_or_default();
    let mut node_state = ListState::default().with_selected(Some(viewed_node));
    let flow_title = run.map_or_else(
        || " Flow ".to_owned(),
        |run| format!(" Flow · #{} ", run.id),
    );
    frame.render_stateful_widget(
        List::new(items).block(pane::block(&flow_title, focus == Focus::Flow)),
        nodes_area,
        &mut node_state,
    );
    let viewed = run.and_then(|run| run.nodes.get(viewed_node));
    let status = viewed.map(|node| node.status);
    let running = status == Some(NodeStatus::Running);
    let failed = status == Some(NodeStatus::Failed);
    let viewing_current = run.is_some_and(|run| run.cursor == viewed_node);
    let viewing_complete = run.is_some_and(|run| viewed_node < run.cursor);
    let show_agent_output = viewing_current && (running || (failed && !stream.is_empty()));
    if detail_view == DetailView::Changes {
        render_working_tree(frame, artifact_area, working_tree, focus);
        return;
    }
    let review = (detail_view == DetailView::Review && !show_agent_output)
        .then(|| artifact_review(artifact))
        .flatten();
    let mut text = if show_agent_output {
        if stream.is_empty() {
            "Waiting for agent output…".to_owned()
        } else {
            stream.join("\n")
        }
    } else {
        review.unwrap_or(artifact).to_owned()
    };
    if let Some(run) = run {
        let guidance = gate_guidance(run, viewed_node);
        if !guidance.is_empty() {
            text = format!("{guidance}\n\n{text}");
        }
    }
    let title = if review.is_some() {
        format!(
            " Review summary · {} · v complete document ",
            status.map_or("", |status| node_status_label(status, viewing_complete))
        )
    } else if !show_agent_output && !artifact.is_empty() && artifact_review(artifact).is_none() {
        " Complete document · no separate summary · v changes ".into()
    } else if !show_agent_output && !artifact.is_empty() {
        " Complete document · includes Handoff · v changes ".into()
    } else {
        detail_title(status, viewing_complete, activity, spinner)
    };
    let scroll = if show_agent_output {
        streaming_scroll(&text, artifact_area)
    } else {
        scroll
    };
    frame.render_widget(
        Paragraph::new(text)
            .block(pane::block(&title, focus == Focus::Flow))
            .scroll((scroll, 0))
            .wrap(Wrap { trim: false }),
        artifact_area,
    );
}

fn render_working_tree(frame: &mut Frame<'_>, area: Rect, view: WorkingTreeView<'_>, focus: Focus) {
    if let Some(error) = view.error {
        frame.render_widget(
            Paragraph::new(format!("Unable to inspect working tree: {error}"))
                .red()
                .block(pane::block(" Working tree ", focus == Focus::Flow))
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }
    if view.changes.is_empty() {
        frame.render_widget(
            Paragraph::new("Working tree clean")
                .dim()
                .block(pane::block(" Working tree ", focus == Focus::Flow)),
            area,
        );
        return;
    }

    let [tree_area, diff_area] = if area.width >= 80 {
        Layout::horizontal([Constraint::Percentage(38), Constraint::Fill(1)]).areas(area)
    } else {
        Layout::vertical([Constraint::Percentage(40), Constraint::Fill(1)]).areas(area)
    };
    let (items, selected_row) = working_tree_items(view.changes, view.selected);
    let mut state = ListState::default().with_selected(Some(selected_row));
    frame.render_stateful_widget(
        List::new(items)
            .block(pane::block(" Working tree ", focus == Focus::Flow))
            .highlight_style(Style::default().on_dark_gray().bold()),
        tree_area,
        &mut state,
    );
    frame.render_widget(
        Paragraph::new(styled_diff(view.diff))
            .block(pane::block(" Diff ", false))
            .scroll((view.scroll, 0))
            .wrap(Wrap { trim: false }),
        diff_area,
    );
}

fn working_tree_items(
    changes: &[WorkingTreeChange],
    selected: usize,
) -> (Vec<ListItem<'static>>, usize) {
    let mut items = Vec::new();
    let mut previous_directories = Vec::<String>::new();
    let mut selected_row = 0;

    for (index, change) in changes.iter().enumerate() {
        let directories = change
            .path
            .parent()
            .into_iter()
            .flat_map(Path::components)
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let shared = directories
            .iter()
            .zip(&previous_directories)
            .take_while(|(left, right)| left == right)
            .count();
        for (depth, directory) in directories.iter().enumerate().skip(shared) {
            items.push(ListItem::new(Line::from(vec![
                Span::from("  ".repeat(depth)).dim(),
                Span::from(format!("{directory}/")).magenta().bold(),
            ])));
        }
        if index == selected {
            selected_row = items.len();
        }
        let name = change.display_path().file_name().map_or_else(
            || change.path.display().to_string(),
            |name| name.to_string_lossy().into(),
        );
        let rename = change
            .previous_path
            .as_ref()
            .map_or_else(String::new, |previous| format!(" ← {}", previous.display()));
        items.push(ListItem::new(Line::from(vec![
            Span::from("  ".repeat(directories.len())).dim(),
            Span::styled(
                format!("{} ", change_marker(change.kind)),
                change_style(change.kind),
            ),
            Span::from(name),
            Span::from(rename).dark_gray(),
        ])));
        previous_directories = directories;
    }

    (items, selected_row)
}

fn change_marker(kind: WorkingTreeChangeKind) -> &'static str {
    match kind {
        WorkingTreeChangeKind::Added => "A",
        WorkingTreeChangeKind::Modified => "M",
        WorkingTreeChangeKind::Deleted => "D",
        WorkingTreeChangeKind::Renamed => "R",
    }
}

fn change_style(kind: WorkingTreeChangeKind) -> Style {
    match kind {
        WorkingTreeChangeKind::Added => Style::default().green().bold(),
        WorkingTreeChangeKind::Modified => Style::default().yellow().bold(),
        WorkingTreeChangeKind::Deleted => Style::default().red().bold(),
        WorkingTreeChangeKind::Renamed => Style::default().cyan().bold(),
    }
}

fn styled_diff(diff: &str) -> Vec<Line<'static>> {
    diff.lines()
        .map(|line| {
            let span = if line.starts_with("+++") || line.starts_with("---") {
                Span::from(line.to_owned()).dim()
            } else if line.starts_with('+') {
                Span::from(line.to_owned()).green()
            } else if line.starts_with('-') {
                Span::from(line.to_owned()).red()
            } else if line.starts_with("@@") {
                Span::from(line.to_owned()).cyan()
            } else if line.starts_with("diff ") || line.starts_with("index ") {
                Span::from(line.to_owned()).dark_gray()
            } else {
                Span::from(line.to_owned())
            };
            Line::from(span)
        })
        .collect()
}

fn streaming_scroll(text: &str, area: Rect) -> u16 {
    let width = area.width.saturating_sub(2);
    let visible_height = usize::from(area.height.saturating_sub(2));
    let rendered_lines = Paragraph::new(text)
        .wrap(Wrap { trim: false })
        .line_count(width);

    u16::try_from(rendered_lines.saturating_sub(visible_height)).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::{
        FlowView, RunSelection, WorkingTreeView, detail_title, node_status_label, render,
        render_run_summary, render_run_title_editor, render_runs, render_step_editor,
        render_working_tree, streaming_scroll,
    };
    use crate::{
        execution::application::AgentConfig,
        runs::domain::{ChannelEntry, Node, NodeStatus, Run},
        terminal::application::{
            ChoicePicker, DetailView, Focus, Message, Model, StepEditor, StepSetting,
        },
        workflow::domain::{WorkingTreeChange, WorkingTreeChangeKind},
    };
    use chrono::{TimeZone, Utc};
    use ratatui::{Terminal, backend::TestBackend};
    use ratatui::{layout::Rect, style::Color};
    use std::collections::HashMap;

    #[test]
    fn gate_guidance_explains_current_and_historical_decisions() {
        let mut run = run_with_status(NodeStatus::Done);
        run.cursor = 0;
        let guidance = super::gate_guidance(&run, 0);
        assert!(guidance.contains("scope"));
        assert!(guidance.contains("start review"));
        assert!(guidance.contains("r request changes"));
        assert!(guidance.contains("e edit artifact"));
        run.cursor = 1;
        let guidance = super::gate_guidance(&run, 0);
        assert!(guidance.contains("revisits this step"));
        assert!(!guidance.contains("a approve"));
        run.nodes[1].status = NodeStatus::Failed;
        assert!(super::gate_guidance(&run, 1).contains("failed"));
        run.nodes[1].status = NodeStatus::Running;
        assert!(super::gate_guidance(&run, 1).is_empty());
    }

    /// implement, a passed review, and a review that waits for a decision.
    fn run_with_two_reviews() -> Run {
        let mut run = run_with_status(NodeStatus::Done);
        run.nodes[0].name = "implement".into();
        run.nodes[0].role = "implementer".into();
        run.nodes.push(Node {
            name: "review-architecture".into(),
            role: "architecture-reviewer".into(),
            ..run.nodes[1].clone()
        });
        run.cursor = 2;
        run
    }

    #[test]
    fn gate_guidance_says_that_a_rework_returns_to_the_waiting_review() {
        let run = run_with_two_reviews();
        assert!(super::gate_guidance(&run, 0).contains("approval returns to review-architecture"));
        assert!(!super::gate_guidance(&run, 1).contains("approval returns"));
    }

    #[test]
    fn flow_pane_title_shows_the_number_of_the_open_run() {
        let mut run = run_with_status(NodeStatus::Done);
        run.id = "0042".into();
        let mut terminal = Terminal::new(TestBackend::new(100, 15)).unwrap();

        terminal
            .draw(|frame| {
                render(
                    frame,
                    frame.area(),
                    FlowView {
                        run: Some(&run),
                        viewed_node: 0,
                        artifact: "",
                        stream: &[],
                        scroll: 0,
                        focus: Focus::Flow,
                        spinner: 0,
                        activity: "",
                        detail_view: DetailView::Artifact,
                        working_tree: WorkingTreeView::empty(),
                        agents: &agent_configs(),
                    },
                );
            })
            .unwrap();

        assert!(buffer_text(&terminal).contains("Flow · #0042"));
    }

    #[test]
    fn outdated_review_shows_that_it_was_validated_before_the_rework() {
        let mut run = run_with_two_reviews();
        run.rework.outdated = vec![1];
        let mut terminal = Terminal::new(TestBackend::new(100, 15)).unwrap();

        terminal
            .draw(|frame| {
                render(
                    frame,
                    frame.area(),
                    FlowView {
                        run: Some(&run),
                        viewed_node: 0,
                        artifact: "",
                        stream: &[],
                        scroll: 0,
                        focus: Focus::Flow,
                        spinner: 0,
                        activity: "",
                        detail_view: DetailView::Artifact,
                        working_tree: WorkingTreeView::empty(),
                        agents: &agent_configs(),
                    },
                );
            })
            .unwrap();

        let row = |y: u16| {
            (0..100)
                .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                .collect::<String>()
        };
        assert!(row(2).contains("Before rework"), "{:?}", row(2));
        assert!(!row(1).contains("Before rework"), "{:?}", row(1));
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn run_with_status(status: NodeStatus) -> Run {
        Run {
            id: "014".into(),
            title: None,
            project: "/work/miau".into(),
            spec: None,
            nodes: vec![
                Node {
                    name: "plan".into(),
                    agent: "claude".into(),
                    role: "planner".into(),
                    writes: "plan.md".into(),
                    status: NodeStatus::Done,
                    session_id: None,
                    session_group: None,
                    duration: Some(std::time::Duration::from_secs(8)),
                    attempts: 1,
                    command: None,
                    skip_if_no_python_changes: false,
                    model: None,
                    effort: None,
                },
                Node {
                    name: "review".into(),
                    agent: "codex".into(),
                    role: "reviewer".into(),
                    writes: "review.md".into(),
                    status,
                    session_id: None,
                    session_group: None,
                    duration: Some(std::time::Duration::from_secs(38)),
                    attempts: 2,
                    command: None,
                    skip_if_no_python_changes: false,
                    model: None,
                    effort: None,
                },
            ],
            cursor: 1,
            channel: vec![ChannelEntry {
                at: Utc.with_ymd_and_hms(2026, 9, 4, 10, 48, 0).unwrap(),
                from: "codex".into(),
                to: Some("you".into()),
                summary: "review needs attention".into(),
            }],
            created_at: Utc.with_ymd_and_hms(2026, 9, 4, 10, 0, 0).unwrap(),
            rework: Default::default(),
        }
    }

    fn agent_configs() -> HashMap<String, AgentConfig> {
        HashMap::from([(
            "codex".into(),
            AgentConfig {
                bin: "codex".into(),
                args: vec![],
                effort: Some("medium".into()),
                resume_args: vec![],
                resume_insert_at: None,
                schema_args: vec![],
                discuss_args: vec![],
                models: vec![],
                efforts: vec![],
                parser: "codex".into(),
            },
        )])
    }

    #[test]
    fn agent_label_includes_configured_model_with_optional_effort() {
        use super::node_agent_label;
        let run = run_with_status(NodeStatus::Running);
        let node = &run.nodes[run.cursor];
        let mut agents = agent_configs();
        agents.get_mut("codex").unwrap().args = vec!["--model".into(), "example-model".into()];
        assert_eq!(
            node_agent_label(node, &agents),
            "review · codex · example-model · medium effort"
        );
        agents.get_mut("codex").unwrap().effort = None;
        assert_eq!(
            node_agent_label(node, &agents),
            "review · codex · example-model"
        );
        assert_eq!(node_agent_label(node, &HashMap::new()), "review · codex");
    }

    #[test]
    fn agent_label_shows_the_model_chosen_for_the_step() {
        use super::node_agent_label;
        let mut run = run_with_status(NodeStatus::Running);
        run.nodes[1].model = Some("gpt-5.6".into());
        let node = &run.nodes[run.cursor];
        let mut agents = agent_configs();
        agents.get_mut("codex").unwrap().args = vec!["--model".into(), "example-model".into()];
        assert_eq!(
            node_agent_label(node, &agents),
            "review · codex · gpt-5.6 · medium effort"
        );
        assert_eq!(
            node_agent_label(node, &HashMap::new()),
            "review · codex · gpt-5.6"
        );
    }

    #[test]
    fn agent_label_shows_the_effort_chosen_for_the_step() {
        use super::node_agent_label;
        let mut run = run_with_status(NodeStatus::Running);
        run.nodes[1].effort = Some("xhigh".into());
        let node = &run.nodes[run.cursor];
        assert_eq!(
            node_agent_label(node, &agent_configs()),
            "review · codex · xhigh effort"
        );
        assert_eq!(
            node_agent_label(node, &HashMap::new()),
            "review · codex · xhigh effort"
        );
    }

    #[test]
    fn run_list_row_surfaces_status_project_step_progress_and_age() {
        let mut terminal = Terminal::new(TestBackend::new(53, 5)).unwrap();
        let runs = [run_with_status(NodeStatus::Failed)];
        let now = Utc.with_ymd_and_hms(2026, 9, 4, 11, 0, 0).unwrap();
        let agents = agent_configs();

        terminal
            .draw(|frame| {
                render_runs(
                    frame,
                    frame.area(),
                    &runs,
                    RunSelection {
                        index: 0,
                        id_query: "",
                    },
                    Focus::Flow,
                    now,
                    &agents,
                );
            })
            .unwrap();

        let text = buffer_text(&terminal);
        assert!(
            [
                "!",
                "Needs attention",
                "014",
                "miau",
                "review · codex · medium effort",
                "1/2",
                "12m ago",
            ]
            .iter()
            .all(|expected| text.contains(expected)),
            "rendered run row was: {text}"
        );
    }

    #[test]
    fn run_list_title_echoes_a_typed_run_id_and_whether_it_matches() {
        let runs = [run_with_status(NodeStatus::Failed)];
        let agents = agent_configs();
        let mut titles = Vec::new();
        for query in ["14", "9"] {
            let mut terminal = Terminal::new(TestBackend::new(53, 5)).unwrap();
            terminal
                .draw(|frame| {
                    let area = frame.area();
                    render_runs(
                        frame,
                        area,
                        &runs,
                        RunSelection {
                            index: 0,
                            id_query: query,
                        },
                        Focus::Flow,
                        Utc::now(),
                        &agents,
                    );
                })
                .unwrap();
            titles.push(buffer_text(&terminal));
        }
        assert!(titles[0].contains("open #14 (Enter)"), "{}", titles[0]);
        assert!(titles[1].contains("no run #9"), "{}", titles[1]);
    }

    #[test]
    fn titled_run_shows_its_title_in_the_list_and_the_summary() {
        let mut run = run_with_status(NodeStatus::Failed);
        run.title = Some("Add CSV export".into());
        let agents = agent_configs();
        let mut terminal = Terminal::new(TestBackend::new(60, 5)).unwrap();
        terminal
            .draw(|frame| {
                let selection = RunSelection {
                    index: 0,
                    id_query: "",
                };
                let area = frame.area();
                render_runs(
                    frame,
                    area,
                    &[run.clone()],
                    selection,
                    Focus::Flow,
                    Utc::now(),
                    &agents,
                );
            })
            .unwrap();
        let list = buffer_text(&terminal);
        assert!(list.contains("014  Add CSV export"), "{list}");

        let mut terminal = Terminal::new(TestBackend::new(46, 18)).unwrap();
        terminal
            .draw(|frame| render_run_summary(frame, frame.area(), Some(&run), &agents))
            .unwrap();
        let summary = buffer_text(&terminal);
        assert!(summary.contains("Title: Add CSV export"), "{summary}");
    }

    #[test]
    fn run_title_editor_keeps_the_end_of_a_long_draft_visible() {
        let mut terminal = Terminal::new(TestBackend::new(50, 1)).unwrap();
        let draft = format!("{} tail end", "界".repeat(30));
        terminal
            .draw(|frame| render_run_title_editor(frame, frame.area(), &draft))
            .unwrap();
        let text = buffer_text(&terminal);
        assert!(
            text.contains("Title: ") && text.contains("tail end"),
            "{text}"
        );
        assert!(text.contains("Enter save · Esc cancel"), "{text}");
    }

    fn step_editor_text(run: &Run, editor: &StepEditor) -> String {
        let mut terminal = Terminal::new(TestBackend::new(70, 8)).unwrap();
        terminal
            .draw(|frame| render_step_editor(frame, run, editor, &agent_configs()))
            .unwrap();
        buffer_text(&terminal)
    }

    #[test]
    fn step_editor_shows_agent_model_effort_and_session_of_each_step() {
        let mut run = run_with_status(NodeStatus::Pending);
        run.nodes[1].attempts = 0;
        run.nodes[1].model = Some("gpt-5.6".into());
        run.nodes.push(Node {
            name: "polish".into(),
            session_group: Some("review".into()),
            ..run.nodes[1].clone()
        });
        run.nodes[1].session_group = Some("review".into());
        run.nodes[2].effort = Some("xhigh".into());
        let editor = StepEditor {
            selected: 1,
            picker: None,
            error: Some("the step has started; only its model and effort can change".into()),
        };
        let text = step_editor_text(&run, &editor);
        for expected in [
            "Steps · run 014",
            "plan    claude · new session · started",
            "> review  codex · gpt-5.6 · medium effort · new session",
            "polish  codex · gpt-5.6 · xhigh effort · continues review",
            "the step has started; only its model and effort can change",
            "a agent · m model · e effort · s session · Esc close",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }
    }

    #[test]
    fn step_editor_lists_the_models_and_marks_the_configured_one() {
        let run = run_with_status(NodeStatus::Pending);
        let mut agents = agent_configs();
        agents.get_mut("codex").unwrap().args = vec!["--model".into(), "gpt-6.2-sol".into()];
        let editor = StepEditor {
            selected: 1,
            picker: Some(ChoicePicker {
                setting: StepSetting::Model,
                choices: vec!["gpt-6.2-sol".into(), "gpt-6.2-astra".into()],
                selected: 1,
            }),
            error: None,
        };
        let mut terminal = Terminal::new(TestBackend::new(70, 12)).unwrap();
        terminal
            .draw(|frame| render_step_editor(frame, &run, &editor, &agents))
            .unwrap();
        let text = buffer_text(&terminal);
        for expected in [
            "Model · review",
            "gpt-6.2-sol (default)",
            "> gpt-6.2-astra",
            "Enter choose · Esc cancel",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }
    }

    #[test]
    fn step_editor_lists_the_efforts_and_marks_the_configured_one() {
        let run = run_with_status(NodeStatus::Pending);
        let editor = StepEditor {
            selected: 1,
            picker: Some(ChoicePicker {
                setting: StepSetting::Effort,
                choices: vec!["low".into(), "medium".into(), "high".into()],
                selected: 2,
            }),
            error: None,
        };
        let mut terminal = Terminal::new(TestBackend::new(70, 12)).unwrap();
        terminal
            .draw(|frame| render_step_editor(frame, &run, &editor, &agent_configs()))
            .unwrap();
        let text = buffer_text(&terminal);
        for expected in [
            "Effort · review",
            "medium (default)",
            "> high",
            "↑↓ effort · Enter choose · Esc cancel",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in {text}");
        }
    }

    #[test]
    fn selected_run_summary_explains_failure_and_latest_activity() {
        let mut terminal = Terminal::new(TestBackend::new(46, 18)).unwrap();
        let run = run_with_status(NodeStatus::Failed);
        let agents = agent_configs();

        terminal
            .draw(|frame| render_run_summary(frame, frame.area(), Some(&run), &agents))
            .unwrap();

        let text = buffer_text(&terminal);
        assert!(
            [
                "Needs attention",
                "Run 014 · miau",
                "Current: review · codex · medium effort",
                "Progress: 1/2 complete",
                "Attempts: 2 · Duration: 38.0s",
                "Next: Resolve review failure",
                "codex → you",
                "review needs attention",
            ]
            .iter()
            .all(|expected| text.contains(expected)),
            "rendered summary was: {text}"
        );
    }

    #[test]
    fn empty_run_list_shows_the_miau_cat_and_human_gated_purpose() {
        let mut terminal = Terminal::new(TestBackend::new(60, 15)).unwrap();
        let agents = HashMap::new();

        terminal
            .draw(|frame| {
                render_runs(
                    frame,
                    frame.area(),
                    &[],
                    RunSelection {
                        index: 0,
                        id_query: "",
                    },
                    Focus::Flow,
                    Utc::now(),
                    &agents,
                );
            })
            .unwrap();

        let text = buffer_text(&terminal);
        let expected = [
            "▄█▄       ▄█▄",
            "███ ▀███▀ ███",
            "miau",
            "one agent at a time · you decide what happens next",
            "No runs yet",
            "create one",
        ];
        let missing = expected
            .iter()
            .filter(|expected| !text.contains(*expected))
            .collect::<Vec<_>>();
        assert!(
            missing.is_empty(),
            "missing {missing:?} from rendered empty state: {text}"
        );
    }

    #[test]
    fn empty_run_list_keeps_the_creation_prompt_in_a_small_pane() {
        let mut terminal = Terminal::new(TestBackend::new(40, 5)).unwrap();
        let agents = HashMap::new();

        terminal
            .draw(|frame| {
                render_runs(
                    frame,
                    frame.area(),
                    &[],
                    RunSelection {
                        index: 0,
                        id_query: "",
                    },
                    Focus::Flow,
                    Utc::now(),
                    &agents,
                );
            })
            .unwrap();

        assert!(buffer_text(&terminal).contains("No runs yet — press n to create one"));
    }

    #[test]
    fn review_view_hides_handoff_but_full_artifact_keeps_it_accessible() {
        let run = run_with_status(NodeStatus::Done);
        let mut terminal = Terminal::new(TestBackend::new(90, 28)).unwrap();
        for (detail_view, show_handoff) in
            [(DetailView::Review, false), (DetailView::Artifact, true)]
        {
            terminal.draw(|frame| {
                render(frame, frame.area(), FlowView {
                    run: Some(&run), viewed_node: 0,
                    artifact: "# Review\nGoal: compact review\n\n# Handoff\nTechnical evidence",
                    stream: &[], scroll: 0, focus: Focus::Flow, spinner: 0,
                    activity: "", detail_view, working_tree: WorkingTreeView::empty(),
                    agents: &HashMap::new(),
                });
            }).unwrap();
            let text = buffer_text(&terminal);
            assert!(text.contains("Goal: compact review"));
            assert!(text.contains(if show_handoff {
                "Complete document"
            } else {
                "Review summary"
            }));
            assert_eq!(text.contains("Technical evidence"), show_handoff);
        }
    }

    #[test]
    fn streaming_scroll_keeps_the_last_line_visible() {
        let text = "one\ntwo\nthree\nfour";

        assert_eq!(streaming_scroll(text, Rect::new(0, 0, 20, 5)), 1);
    }

    #[test]
    fn streaming_scroll_accounts_for_wrapped_lines() {
        let text = "123456789";

        assert_eq!(streaming_scroll(text, Rect::new(0, 0, 6, 4)), 1);
    }

    #[test]
    fn streaming_scroll_stays_at_the_top_when_content_fits() {
        assert_eq!(streaming_scroll("one\ntwo", Rect::new(0, 0, 20, 5)), 0);
    }

    #[test]
    fn node_status_labels_describe_the_human_action() {
        assert_eq!(
            [
                node_status_label(NodeStatus::Pending, false),
                node_status_label(NodeStatus::Running, false),
                node_status_label(NodeStatus::Done, false),
                node_status_label(NodeStatus::Done, true),
                node_status_label(NodeStatus::Failed, false),
                node_status_label(NodeStatus::Skipped, true),
            ],
            [
                "Ready",
                "Working",
                "Waiting for you",
                "Complete",
                "Needs attention",
                "Skipped"
            ]
        );
    }

    #[test]
    fn detail_title_distinguishes_work_from_human_attention() {
        assert_eq!(
            [
                detail_title(Some(NodeStatus::Running), true, "thinking", 0),
                detail_title(Some(NodeStatus::Done), false, "thinking", 0),
                detail_title(Some(NodeStatus::Done), true, "", 0),
            ],
            [
                " Working ⠋ · thinking ".to_owned(),
                " Artifact · waiting for you ".to_owned(),
                " Artifact · complete ".to_owned(),
            ]
        );
    }

    #[test]
    fn selected_agent_is_scrolled_into_the_flow_list_viewport() {
        let run = Run {
            id: "001".into(),
            title: None,
            project: ".".into(),
            spec: None,
            nodes: (0..10)
                .map(|index| Node {
                    name: format!("node{index}"),
                    agent: "agent".into(),
                    role: "role".into(),
                    writes: format!("node{index}.md"),
                    status: NodeStatus::Done,
                    session_id: None,
                    session_group: None,
                    duration: None,
                    attempts: 1,
                    command: None,
                    skip_if_no_python_changes: false,
                    model: None,
                    effort: None,
                })
                .collect(),
            cursor: 0,
            channel: vec![],
            created_at: Utc::now(),
            rework: Default::default(),
        };
        let mut terminal = Terminal::new(TestBackend::new(50, 15)).unwrap();

        terminal
            .draw(|frame| {
                render(
                    frame,
                    frame.area(),
                    FlowView {
                        run: Some(&run),
                        viewed_node: 9,
                        artifact: "",
                        stream: &[],
                        scroll: 0,
                        focus: Focus::Flow,
                        spinner: 0,
                        activity: "",
                        detail_view: DetailView::Artifact,
                        working_tree: WorkingTreeView::empty(),
                        agents: &HashMap::new(),
                    },
                );
            })
            .unwrap();

        let mut visible_flow = String::new();
        for y in 1..8 {
            for x in 0..50 {
                visible_flow.push_str(terminal.backend().buffer()[(x, y)].symbol());
            }
        }
        assert!(visible_flow.contains("node9"));
    }

    #[test]
    fn working_main_pane_shows_activity_before_output_and_then_live_output() {
        let run = run_with_status(NodeStatus::Running);
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        for stream in [
            vec![],
            vec![
                "Reading src/main.rs".to_owned(),
                "Editing the implementation".to_owned(),
            ],
        ] {
            terminal
                .draw(|frame| {
                    render(
                        frame,
                        frame.area(),
                        FlowView {
                            run: Some(&run),
                            viewed_node: run.cursor,
                            artifact: "Old artifact contents",
                            stream: &stream,
                            scroll: 0,
                            focus: Focus::Flow,
                            spinner: 0,
                            activity: "starting",
                            detail_view: DetailView::Review,
                            working_tree: WorkingTreeView::empty(),
                            agents: &HashMap::new(),
                        },
                    )
                })
                .unwrap();
            let text = buffer_text(&terminal);
            assert!(text.contains("Working ⠋ · starting"));
            assert!(!text.contains("Old artifact contents"));
            if stream.is_empty() {
                assert!(text.contains("Waiting for agent output"));
            } else {
                assert!(stream.iter().all(|line| text.contains(line)));
            }
        }
    }

    #[test]
    fn flow_working_indicator_animates_on_ticks_without_agent_output() {
        let mut terminal = Terminal::new(TestBackend::new(60, 15)).unwrap();
        let mut ui = Model::default();
        for status in [
            NodeStatus::Running,
            NodeStatus::Done,
            NodeStatus::Failed,
            NodeStatus::Pending,
            NodeStatus::Skipped,
        ] {
            let run = run_with_status(status);
            let mut rows = Vec::new();
            for _ in 0..5 {
                terminal
                    .draw(|frame| {
                        render(
                            frame,
                            frame.area(),
                            FlowView {
                                run: Some(&run),
                                viewed_node: 0,
                                artifact: "",
                                stream: &[],
                                scroll: 0,
                                focus: Focus::Flow,
                                spinner: ui.spinner,
                                activity: "",
                                detail_view: DetailView::Changes,
                                working_tree: WorkingTreeView::empty(),
                                agents: &HashMap::new(),
                            },
                        )
                    })
                    .unwrap();
                rows.push(
                    (0..60)
                        .map(|x| terminal.backend().buffer()[(x, 2)].symbol())
                        .collect::<String>(),
                );
                ui.update(Message::Tick);
            }
            if status == NodeStatus::Running {
                assert!(rows[0].contains("Working"));
                assert_ne!(
                    rows[0], rows[1],
                    "Working must animate even when viewing another step or changes"
                );
                assert_eq!(rows[0], rows[4], "animation should repeat");
            } else {
                assert!(
                    rows.iter().all(|row| row == &rows[0]),
                    "idle statuses must stay still"
                );
            }
        }
    }

    #[test]
    fn flow_rows_visually_separate_agent_status_and_metadata() {
        let run = run_with_status(NodeStatus::Done);
        let mut terminal = Terminal::new(TestBackend::new(50, 15)).unwrap();

        terminal
            .draw(|frame| {
                render(
                    frame,
                    frame.area(),
                    FlowView {
                        run: Some(&run),
                        viewed_node: 0,
                        artifact: "",
                        stream: &[],
                        scroll: 0,
                        focus: Focus::Channel,
                        spinner: 0,
                        activity: "",
                        detail_view: DetailView::Artifact,
                        working_tree: WorkingTreeView::empty(),
                        agents: &HashMap::new(),
                    },
                );
            })
            .unwrap();

        let buffer = terminal.backend().buffer();
        assert_eq!(
            (
                buffer[(11, 2)].fg,
                buffer[(19, 2)].fg,
                buffer[(32, 2)].fg,
                buffer[(48, 2)].fg
            ),
            (
                Color::Magenta,
                Color::DarkGray,
                Color::Yellow,
                Color::DarkGray
            )
        );
    }

    #[test]
    fn flow_rows_show_the_model_effort_and_session_of_each_step() {
        let mut run = run_with_status(NodeStatus::Pending);
        run.nodes[1].model = Some("gpt-5.6".into());
        run.nodes[1].effort = Some("xhigh".into());
        run.nodes[1].session_group = Some("review".into());
        run.nodes.push(Node {
            name: "polish".into(),
            ..run.nodes[1].clone()
        });
        let mut agents = agent_configs();
        agents.get_mut("codex").unwrap().args = vec!["--model".into(), "example-model".into()];
        let mut terminal = Terminal::new(TestBackend::new(80, 15)).unwrap();

        terminal
            .draw(|frame| {
                render(
                    frame,
                    frame.area(),
                    FlowView {
                        run: Some(&run),
                        viewed_node: 0,
                        artifact: "",
                        stream: &[],
                        scroll: 0,
                        focus: Focus::Flow,
                        spinner: 0,
                        activity: "",
                        detail_view: DetailView::Artifact,
                        working_tree: WorkingTreeView::empty(),
                        agents: &agents,
                    },
                );
            })
            .unwrap();

        let row = |y: u16| {
            (0..80)
                .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                .collect::<String>()
        };
        for (y, expected) in [
            (
                1,
                "  plan    claude                         new session       Complete 8.0s",
            ),
            (
                2,
                "> review  codex   gpt-5.6  xhigh effort  new session       Ready 38.0s",
            ),
            (
                3,
                "  polish  codex   gpt-5.6  xhigh effort  continues review  Ready 38.0s",
            ),
        ] {
            assert!(
                row(y).contains(expected),
                "missing {expected:?} in {:?}",
                row(y)
            );
        }
    }

    #[test]
    fn working_tree_renders_hierarchy_status_colors_and_diff_colors() {
        let changes = vec![
            WorkingTreeChange::new("docs/new.md", WorkingTreeChangeKind::Added),
            WorkingTreeChange::new("src/changed.rs", WorkingTreeChangeKind::Modified),
            WorkingTreeChange::new("src/removed.rs", WorkingTreeChangeKind::Deleted),
            WorkingTreeChange::renamed("old.rs", "src/renamed.rs"),
        ];
        let mut terminal = Terminal::new(TestBackend::new(100, 18)).unwrap();

        terminal
            .draw(|frame| {
                render_working_tree(
                    frame,
                    frame.area(),
                    WorkingTreeView {
                        changes: &changes,
                        selected: 0,
                        diff: "@@ -1 +1 @@\n-old line\n+new line",
                        scroll: 0,
                        error: None,
                    },
                    Focus::Flow,
                );
            })
            .unwrap();

        let buffer = terminal.backend().buffer();
        let text = buffer_text(&terminal);
        assert!(text.contains("docs/") && text.contains("src/") && text.contains("← old.rs"));
        assert!(
            [
                ("A", Color::Green),
                ("M", Color::Yellow),
                ("D", Color::Red),
                ("R", Color::Cyan),
                ("+", Color::Green),
                ("-", Color::Red),
            ]
            .iter()
            .all(|(symbol, color)| buffer
                .content
                .iter()
                .any(|cell| cell.symbol() == *symbol && cell.fg == *color))
        );
    }
}
