use super::super::*;
use std::fs;

const DOCUMENT: &str = "# Review\n## D1: Storage?\nStatus: Open\nRecommendation: TOML.\n## D2: Migrate?\nStatus: Open\nRecommendation: No.\n# Handoff\nDetails.";

struct Fixture {
    root: PathBuf,
    app: App,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "miau-answer-ui-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(&root).unwrap();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        fs::write(root.join("agents.toml"), format!(
            "[fake]\nbin = '/bin/sh'\nparser = 'claude'\nargs = ['-c', 'printf \"%s\" \"$1\" > submitted-prompt.md; cat \"$2\"', 'fake', '{{prompt}}', '{}']\n",
            source.join("tests/fixtures/claude.jsonl").display()
        )).unwrap();
        let mut app = App::load(UiConfig {
            runs: root.join("runs"),
            agents: root.join("agents.toml"),
            workflow: source.join("workflow.toml"),
            roles: source.join("roles"),
        })
        .unwrap();
        let run = Run {
            id: "001".into(),
            title: None,
            project: root.clone(),
            spec: None,
            cursor: 0,
            channel: vec![],
            created_at: Utc::now(),
            rework: Default::default(),
            nodes: vec![Node {
                name: "plan".into(),
                agent: "fake".into(),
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
            }],
        };
        app.repository.save(&run).unwrap();
        app.repository.write("001", "plan.md", DOCUMENT).unwrap();
        app.runs.push(run);
        app.open_selected().unwrap();
        Self { root, app }
    }

    fn answer(&mut self) {
        self.app.ui.open_answer();
        self.app
            .ui
            .update(Message::Paste("Sí, TOML.\nPreserve settings.".into()));
        self.app.save_answer().unwrap();
        self.app.ui.cancel_prompt();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn answer_draft_survives_navigation_without_submitting() {
    let mut fixture = Fixture::new();
    fixture.answer();
    fixture.app.return_to_run_list();
    fixture.app.open_selected().unwrap();
    fixture.app.ui.open_answer();
    assert_eq!(fixture.app.ui.prompt, "Sí, TOML.\nPreserve settings.");
    assert!(!fixture.root.join("runs/001/feedback-0.md").exists());
    assert!(fixture.app.running.is_none());
}

#[test]
fn escape_closes_answer_in_one_press_and_preserves_draft() {
    for key in [
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    ] {
        let mut fixture = Fixture::new();
        fixture.app.ui.open_answer();
        fixture.app.ui.update(Message::Paste("Sí, TOML.".into()));
        fixture.app.handle_answer_key(key, 80).unwrap();
        assert_eq!(fixture.app.ui.mode, Mode::Gate);
        assert!(fixture.app.running.is_none());
        assert!(!fixture.root.join("runs/001/feedback-0.md").exists());
        fixture.app.return_to_run_list();
        fixture.app.open_selected().unwrap();
        fixture.app.ui.open_answer();
        assert_eq!(fixture.app.ui.prompt, "Sí, TOML.");
    }
}

#[test]
fn answer_enter_keeps_editing_with_a_newline() {
    let mut fixture = Fixture::new();
    fixture.app.ui.open_answer();
    fixture.app.ui.update(Message::Paste("Sí, TOML.".into()));
    fixture
        .app
        .handle_answer_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), 80)
        .unwrap();
    assert_eq!(fixture.app.ui.mode, Mode::Prompt(PromptKind::Answer));
    assert_eq!(fixture.app.ui.prompt, "Sí, TOML.\n");
}

#[tokio::test]
async fn submitting_empty_answers_does_not_start_an_agent() {
    let mut fixture = Fixture::new();
    fixture.app.submit_answers().await.unwrap();
    assert!(fixture.app.running.is_none());
    assert!(
        fixture
            .app
            .ui
            .error
            .as_ref()
            .unwrap()
            .contains("Enter an answer")
    );
}

#[tokio::test]
async fn submission_reloads_edited_artifact_before_sending() {
    let mut fixture = Fixture::new();
    fixture.answer();
    fixture
        .app
        .repository
        .write(
            "001",
            "plan.md",
            &DOCUMENT.replace("Storage?", "Delete data?"),
        )
        .unwrap();
    fixture.app.submit_answers().await.unwrap();
    assert!(fixture.app.running.is_none());
    assert!(
        fixture
            .app
            .ui
            .error
            .as_ref()
            .unwrap()
            .contains("changed on disk")
    );
    assert!(
        fixture
            .app
            .ui
            .decision_drafts
            .feedback(&fixture.app.ui.questions)
            .is_none()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn submitted_answers_reach_fake_agent_and_return_to_human_review() {
    let mut fixture = Fixture::new();
    fixture.answer();
    fixture.app.submit_answers().await.unwrap();
    assert_eq!(fixture.app.ui.mode, Mode::Streaming);
    assert_ne!(fixture.app.ui.detail_view, DetailView::Decisions);
    let feedback = fixture.app.repository.read("001", "feedback-0.md").unwrap();
    assert!(feedback.contains("## D1: Storage?"));
    assert!(feedback.contains("Sí, TOML.\nPreserve settings."));
    assert!(!feedback.contains("## D2"));
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(event) = next_agent_event(&mut fixture.app.running).await {
            fixture.app.accept_event(event).unwrap();
        }
        fixture.app.stream_closed().unwrap();
    })
    .await
    .unwrap();
    let prompt = fs::read_to_string(fixture.root.join("submitted-prompt.md")).unwrap();
    assert!(prompt.contains(&feedback));
    assert_eq!(fixture.app.ui.mode, Mode::Gate);
    let run = fixture.app.repository.load("001").unwrap();
    assert_eq!(run.cursor, 0);
    assert_eq!(run.nodes[0].status, NodeStatus::Done);
    assert_eq!(run.nodes[0].writes, "plan_v2.md");
    assert_eq!(
        fixture.app.repository.read("001", "plan.md").unwrap(),
        DOCUMENT
    );
}

#[test]
fn decision_screen_renders_questions_and_answer_on_small_and_regular_terminals() {
    let mut fixture = Fixture::new();
    fixture.answer();
    for (width, height) in [(1, 1), (25, 8), (100, 30)] {
        let mut terminal =
            Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw(frame, &mut fixture.app))
            .unwrap();
        if width == 100 {
            let text: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(text.contains("D1: Storage?"));
            assert!(text.contains("D2: Migrate?"));
            assert!(text.contains("Sí, TOML."));
        }
    }
}

#[test]
fn reference_reload_reads_disk_without_changing_the_main_document_or_decisions() {
    let mut fixture = Fixture::new();
    fixture.app.ui.references_open = true;
    fixture
        .app
        .repository
        .write(
            "001",
            "plan.md",
            "D1: Updated on disk.\nBR-3: Keep audit records.",
        )
        .unwrap();
    fixture.app.reload_reference().unwrap();
    assert_eq!(
        fixture.app.reference_artifact,
        "D1: Updated on disk.\nBR-3: Keep audit records."
    );
    assert_eq!(fixture.app.artifact, DOCUMENT);
    assert_eq!(fixture.app.ui.questions.len(), 2);
    fixture.app.reload_artifact().unwrap();
    assert_eq!(fixture.app.reference_artifact, fixture.app.artifact);
    fs::remove_file(fixture.app.repository.path("001", "plan.md").unwrap()).unwrap();
    fixture.app.reload_reference().unwrap();
    assert!(fixture.app.reference_artifact.is_empty());
}

#[test]
fn reference_and_main_document_render_different_steps_together() {
    let mut fixture = Fixture::new();
    let run = fixture.app.run.as_mut().unwrap();
    let mut critique = run.nodes[0].clone();
    critique.name = "critique".into();
    critique.writes = "critique.md".into();
    run.nodes.push(critique);
    fixture
        .app
        .repository
        .write(
            "001",
            "critique.md",
            "BR-3: Reconsider the retention policy.",
        )
        .unwrap();
    fixture.app.ui.references_open = true;
    fixture.app.browse_node(true).unwrap();
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
    terminal
        .draw(|frame| draw(frame, &mut fixture.app))
        .unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("BR-3: Reconsider the retention policy."));
    assert!(text.contains("D1: Storage?"));
    assert!(text.contains("plan.md"));
    assert_eq!(fixture.app.ui.viewed_node, 1);
    assert_eq!(fixture.app.ui.reference_node, 0);
    assert!(fixture.app.running.is_none());
}
