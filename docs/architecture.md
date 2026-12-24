# Architecture guide

## Context map

`runs` is the persistence-backed aggregate. A `Run` owns nodes, cursor
position, decisions, sessions, durations, and the human-facing activity log.
Its application layer defines `RunRepository`, `ArtifactRepository`, and
`TextRepository`; its infrastructure layer implements them with atomic JSON and
plain files.

`execution` is the anti-corruption layer around external CLIs. Native output
is parsed once into the normalized `Event` domain type. The application layer
exposes `Request`, `CommandSpec`, and `AgentAdapter`; Tokio process spawning,
line reading, raw event teeing, cancellation, and provider parsers live in
infrastructure.

`workflow` owns declarative workflow nodes and the human-gated orchestration
use case. Prompt assembly reads role/spec/artifact content through repository
ports. Severity and likelihood in critique/review output are presentation data only; they must
never control a transition.

A rework returns to the review that caused it. `Run::evaluation_of` selects the waiting
review when only completed reviews are between it and the revisited step; `revisit`
stores it in `Run::rework`, and approval of the reworked step moves the cursor there.
The reviews in between keep their artifacts and are recorded as outdated until they
run again. Only the human's revisit and approval move the cursor; findings never do.

Working-tree inspection is exposed through the workflow application's
`WorkingTreeRepository` port. Git status parsing and diff process execution live
in workflow infrastructure, while the terminal consumes only normalized change
kinds and paths.

Agent output uses one Markdown artifact with a human `# Review` section and an
additional `# Handoff` section. Workflow prompt assembly includes the output
contract and an index of current completed upstream artifact paths, plus any
following revision feedback. It does not inline those reports. Agents must read
relevant files from disk even when resuming a session; missing required inputs
must be reported. The terminal extracts Review for display only, preserving the
full artifact for editing and legacy-output fallback. Neither section controls
approval, and length targets are advisory so findings are never discarded.
The output contract asks agents to hard-wrap prose near 120 characters, staying
within 150 where practical, with exceptions for syntax-sensitive content such
as code, tables, and links. This is a writing instruction; persistence does not
reformat agent output or existing artifacts.

The shared contract gives human questions stable `D1`, `D2`, etc. headings within
Review, with explicit Open or Resolved status. Workflow application code parses
these questions independently of agent providers and terminal rendering. The
terminal presents open questions and edits answer drafts; explicit submission
uses the existing revision/revisit use case and never approves the workflow.
Drafts are stored through the artifact repository as `decision-drafts-N.json`,
scoped to a run and step. Each answer is associated with the full question text,
preventing reuse when an artifact edit changes the question. Old drafts remain
on disk. Submission re-reads the artifact and requires review if questions have
changed since display. The versioned feedback file preserves submitted questions
and answers before the agent starts. No transcript forwarding is involved.

Operator requests let a running agent ask the human to run a command that needs a privilege the agent lacks, such as
`sudo`. The request, outcome, and display quoting are `execution/domain/operator` types; the `OperatorRequests` port
and the `receive` use case live in the execution application layer. Infrastructure stores each request and outcome as
files in the run's `requests/` directory. The agent side (`miau ask`) only writes one line to the `requests/inbox`
named pipe and only reads files, because an agent sandbox may forbid file writes (the Codex read-only sandbox does).
The miau that started the agent owns the pipe for the lifetime of that agent, assigns request numbers, and withdraws
unanswered requests when the agent ends. The operator side (`miau op`) runs the command on the operator's terminal and
writes the outcome atomically; the asking process polls for it. The terminal context only displays waiting requests
and passes the directory to the `!` shell. For zsh and bash, it also writes a startup file to `requests/shell/` that loads
the operator's own configuration and puts `miau op N` on the first prompt. No request is ever run without the operator
submitting its command line, the outcome goes only to the asking process, and nothing here approves or advances a
workflow step.

Workflow nodes may opt into a named session group. At process start, the
orchestrator selects only the newest captured session from an earlier node with
the same group and configured agent. The session ID remains part of persisted
run state; the execution layer only receives the resolved opaque ID and renders
the provider-specific resume arguments.

`terminal` is a driving adapter rather than a business domain. Its application
layer contains the pure `Model`, `Message`, and `Model::update` state machine.
Its infrastructure layer owns EventStream input, ratatui rendering, terminal
handoff, and effectful calls into the other contexts.

Optional artifact diagrams use value types in `runs/domain/diagram` and a pure
Handoff-fence parser and validator in `runs/application/diagram`. They are part
of the canonical Markdown artifact and its existing version history. Terminal application code owns hierarchy selection
and the `SourceRepository` port; terminal infrastructure renders relationships,
resolves source files within the project, and performs the editor handoff.
Diagram reloads replace cached data, including clearing stale graphs on parse
errors. Before opening a source, the artifact is reread and the selected node
and reference are checked again. Diagram browsing and saving notes never invoke
workflow decisions or agent execution; explicit note submission requests a revision. Observed diagrams require edge source references and are
labelled extractor-reported when provenance is present, otherwise agent-reported.
Parsing does not establish their factual correctness or authenticate metadata. See the
[diagram guide](diagrams.md) for the schema, limits, and interaction model.

Diagram notes live in the runs application layer and persist through `ArtifactRepository` as `diagram-notes-N.json`.
They bind node IDs to the exact parsed graph snapshot, preserving previous notes while preventing reuse for changed
relationships or evidence. Terminal application code owns pure drill-down navigation; infrastructure renders boxes and
coordinates note editing and explicit submission. Submission rereads the artifact and uses the ordinary workflow
revision/revisit path, preserving feedback before starting one agent and returning to the human gate afterward.

The `runs/application/generate_diagram` use case accepts a `DiagramExtractor`
port and validates its observed graph before returning a Markdown artifact.
The TypeScript infrastructure adapter starts one Node process with an embedded
script and the target project's compiler package. Module scope uses compiler
resolution and AST walking. Type scope builds a `Program` and `TypeChecker`,
indexes supported project declarations by symbol, and resolves source-backed
semantic relationships through those symbols. Source text is never sent to a
model.
The standalone CLI writes stdout or a new output file and never changes run
state. A configured command workflow node can persist that stdout through the
normal versioned-artifact lifecycle. Optional provenance records deterministic
input fingerprints and warnings but is not an authenticity guarantee.

Determinism belongs to extraction: the compiler resolves module specifiers, the
extractor orders nodes and edges stably, and provenance fingerprints the inputs
read during extraction. Identical inputs and compiler/runtime environment yield
identical output, including across relocated checkouts. Agent explanations and
proposed designs are separate, nondeterministic content. Stored graphs are
snapshots; viewing or editing source files does not regenerate them. This keeps
generation explicit and the human decision gate independent of graph content.

## Dependency rules

Allowed:

```text
runs/infrastructure   → runs/application → runs/domain
execution/infrastructure → execution/application → execution/domain
workflow/infrastructure → workflow/application → workflow/domain
terminal/infrastructure → terminal/application
```

Cross-context dependencies must target a public domain type or application
port. Examples: workflow may consume run repository ports and execution events;
terminal may coordinate workflow and execution. A domain module must not import
an application or infrastructure module.

The integration test [tests/architecture.rs](../tests/architecture.rs) protects
the most important inward-dependency rules. Extend it when a new context or
layer is added.

## Adding an agent

Implement the adapter/parser in `src/execution/infrastructure/`, add fixture
coverage under `tests/fixtures/`, and register only the infrastructure mapping
needed to construct it. Do not change UI or workflow transition code. The
adapter must emit existing normalized event variants; adding a provider must
not leak native JSON into the rest of the application.

Verify the installed CLI's `--help` output before committing command flags.
Never substitute an unverified flag. Keep unverified providers out of the
default configuration.

## Persistence invariants

The filesystem repository is the source of truth. Writes to `state.json` use a
temporary file and rename. Artifact edits are read again from disk after an
editor handoff. Agent artifact writes use the next unused `_vN` filename and
never overwrite an existing result. Snapshots use the next unused numbered
suffix and are never overwritten. A stale `Running` node loaded after a reboot
becomes a visible failure requiring a human decision.

Mutable artifact-repository writes, including answer drafts, use a sibling
`.tmp` file followed by rename so a failed write preserves the previous file.
Versioned agent artifacts and feedback retain their existing exclusive-create
behavior. Draft save errors propagate through terminal cleanup and are surfaced
to the operator; the last successfully saved draft remains available.

Human revision requests are preserved in full as versioned `feedback-N.md`
files in the run directory (N is the zero-based workflow step index), before
re-queuing the step. The activity channel remains a compact summary. A revision
prompt references the current artifact path so manual edits are read from disk;
a failed prior attempt may have no artifact. Feedback files are history, not
an automatic approval or routing mechanism.

A successful interactive discussion returns to an editable update request.
Only explicit submission enters the existing revision use case; cancelling
leaves the workflow gate unchanged. The resumed session supplies discussion
context, without transcript forwarding. Disk edits made during the interactive
session remain canonical even when the update request is cancelled.

The UML class renderer reads version 2 classifier members from the artifact and draws the whole graph with
UML connectors. Class selection, relationship traversal, history, and pan state belong to the terminal application
layer; terminal geometry and drawing belong to infrastructure. A stable two-column canvas contains each classifier
once, including disconnected types; selection highlights relationships without filtering the graph. UML is requested
only after implementation, with stable IDs across revisions. Legacy untyped graphs retain the hierarchy renderer.
Member changes alter the graph snapshot identity used for notes, so old notes cannot silently attach to a changed model.
