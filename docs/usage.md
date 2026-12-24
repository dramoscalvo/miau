# Using miau

[Back to README](../README.md)

The initial screen summarizes each run's status, project, current workflow step, progress, and latest activity time.
Moving the selection updates the detail pane with the next human action, current attempt and duration, and recent
activity. Use Up/Down or `j`/`k` to move one run, Page Up/Page Down to move ten, and `g`/`G` or Home/End to jump to
the first or last run. Runs sort by ID, so `G` selects the newest run. To open a run by ID, type its number and press
Enter; leading zeros are optional, so `1` opens run `001`. The selection follows each digit, and the list title shows
the typed ID or reports that no run matches. Backspace removes a digit, and Esc or any movement key clears the ID.
Press `n` to create a run, or Enter to open the selected run.

Press `d` on the run list to delete the selected run. miau asks for a confirmation in the bottom bar: `y` deletes the
run directory, with its `state.json`, artifacts, and earlier versions, and `n` or Esc keeps it. The deletion is
permanent; miau does not keep a copy. miau never deletes a run without this confirmation. If the deletion fails, the
run list shows the error and reloads from disk, so it also shows a run that was deleted only partially.

Each run can have a title, which the list and the selected-run pane show next to its ID. When a step starts for the
first time with an initial prompt, an untitled run takes the first nonblank line of that prompt as its title, without
leading `#` characters and limited to 80 columns. Press `t` on the run list to set or change the selected run's title in
the bottom bar; Enter saves it to `state.json`, Esc discards the change, and saving a blank title removes it. Runs
created before titles existed stay untitled until you name them with `t`.

Each run can also set the agent, model, effort, and session of each step. Press `m` on the run list, or in an open run
that waits for a decision, to open the step popup. It shows one row for each step, for example
`implement  claude · claude-fable-5-2 · high effort · new session`. Use Up/Down or `j`/`k` to select a step, then:

- `a` gives the step to the next agent in `agents.toml`. The step then uses the configured model and effort of that
  agent in a new session.
- `m` or Enter opens the list of models for the agent of the step. Use Up/Down or `j`/`k` to select a model, Enter
  to choose it, and Esc or `q` to close the list. The model from `agents.toml` shows `(default)`; choose it to return
  the step to the configured model. See [Configuration](configuration.md) for the models in the list.
- `e` opens the list of effort levels for the agent of the step. It works like the list of models. The effort from
  `agents.toml` shows `(default)`.
- `s` changes the session: a new session, or `continues <step>` for each earlier session of the same agent.

Esc closes the popup. miau saves each change to `state.json` immediately. The default `implement` step starts a new
session. You can choose `continues plan` when both steps use the same agent. After a step starts, only its model and
effort can change, because its session belongs to its agent. A new model or effort applies when the step starts again,
also when it resumes its session. Discussions (`d`) use `discuss_args` without a model or effort. The agent CLI
reports unknown model names and effort levels.

The Flow list of an open run also shows these settings, in aligned columns: step, agent, model, effort, session,
status, and duration, for example `implement  claude  claude-fable-5-2  high effort  new session  Ready`. Command
steps leave the model, effort, and session columns blank. When no step has a model or an effort, that column is not
shown. The run list and the selected-run summary show the model and effort of the current step.

The bottom bar shows the main actions for the current screen. Press `?` to open the full shortcut popup, or `F1`
while typing in a prompt. Scroll help with Up/Down or Page Up/Page Down; `Esc`, `?`, or `F1` closes it. Help leaves
your current screen and draft intact, and workflow action keys are inactive until you close it. miau does not
capture the mouse, so you can select text with the mouse and copy it with the terminal's own copy shortcut.

Before starting a pending node, press `p`, type an initial prompt, and press Enter to save it; then press `s` to start
the node. After an agent finishes, `r` opens **Request changes** and Enter sends it immediately. `p` remains an alias.
Before a step starts, `r` also opens the initial prompt box. The box opens in Vim-style Normal mode and wraps and grows
to one-third of the window. Use `i`, `a`, `I`, or `A` to enter Insert mode, or `o`/`O` to open a new line below/above
the current line; `Esc` or `Ctrl+C` returns to Normal mode. In Normal mode, `h`, `j`, `k`, `l` (or the arrow keys) move the cursor;
`w`/`b`/`e` move by word; and `W`/`B`/`E` move by whitespace-delimited WORD. Use `0`, `^`, and `$` for line boundaries,
`gg`/`G` for document boundaries, and `x` to delete a character. Use `dd` to delete the current line, `D` to delete
through the end of the line, `yy` or `Y` to yank the current line, and `p` to paste the last yanked or deleted text. The
`diw`/`ciw`/`yiw` commands delete/change/yank the word under the cursor; `daw`/`caw`/`yaw` include its adjacent
whitespace, and uppercase `W` works for each text object. Press `Esc` again from Normal mode to cancel the prompt. In
Insert mode, the terminal's clipboard shortcut (commonly `Ctrl+Shift+V` or `Shift+Insert`) pastes system clipboard text,
including multiple lines. Normal-mode `p` only pastes text yanked or deleted within miau. At each decision gate,
guidance explains what to check and which step approval will start. Choose the action that matches your intention:

| Intention | Action | Result |
| --- | --- | --- |
| Accept this result | `a` **Approve & continue** | Starts the next step, or completes the workflow. |
| Ask the agent to change something | `r` **Request changes** (`p` also works) | Sends your feedback and produces a new artifact version for human review. |
| Understand or explore the result | `d` **Discuss with agent** | Opens the captured interactive session, then offers to update the artifact. |
| Correct the document yourself | `e` **Edit artifact** | Opens the current Markdown file in `$EDITOR`; the preview reloads on return. |

Request changes is the normal feedback path. Describe the desired change, for example: “Keep the existing storage format
and add a case for an empty input.” You do not need to create a custom feedback file. miau saves each submitted request
in its run directory as `feedback-N.md` (N is the zero-based step index), with numbered versions for later requests.
These preserve the full text; the activity channel shows only a short summary. Unsent drafts are not persisted.

Press uppercase `E` on a completed or failed agent step to request fixes based on its evaluation. For example, select
the planner after its critique finishes and press `E`. This opens Request changes with a ready-made request that names
the evaluation and asks the agent to revise the selected step's result. Press Enter to send, edit the request first
with `i`, or press Esc to cancel. A completed evaluation must follow the step and no agent may be running. The agent
reads the evaluation artifact from disk through the existing revision feedback reference. This action does not approve
a step; the revised result returns for human review.

### Rework returns to the review that caused it

The evaluation of a step is normally the step that follows it. When a review waits for your decision and only completed
reviews are between it and the selected step, the waiting review is the evaluation instead. For example, in the default
workflow, the architecture review finds a problem after the functional review passed. Select the implementer and press
`E` or `r`: the request gives the architecture review as feedback, and the gate guidance says that approval returns to
`review-architecture`. When you approve the reworked implementation, miau starts the architecture review again and does
not run the functional review again.

A review that approval skips keeps its result and shows **Before rework** in the flow list. Its artifact examined code
that has changed since then, and later agents see that mark in their upstream artifact list. If the rework changed
behavior, select that review and press `r` to run it again; the mark goes away when the review starts. Skip, return to
the previous step, or finish the run clears a pending return point. A step is a review when its role name contains
`critic` or `review`. If a step that is not a review is between, such as the implementer after a plan revision, approval
continues in order and later steps are offered again.

Decision answers have a dedicated view and persisted drafts. Whenever a selected step's artifact contains open
decisions, **Decisions** opens by default. Use Up/Down or `j`/`k` to select a question and Enter to edit its answer.
The view shows each decision's ID and draft status, with the selected question's context, recommendation, and answer
below. Page Up/Page Down scroll the question and answer. Left/Right still select workflow steps, and `v` cycles through
Decisions, Review summary, Complete document, Git changes, and Diagram; views absent from the artifact are skipped.

Answer fields open ready to type. Enter inserts a newline; Escape or Ctrl+C saves the draft and returns directly to
Decisions in one press. Arrow keys, Backspace, Delete, and multiline clipboard paste work. Each edit saves the draft
in `decision-drafts-N.json` in the run directory, scoped to the zero-based step index N. Drafts survive navigation and
restarting miau. This differs from the unsent free-form Request changes box described above.

From Decisions, press uppercase `S` (**Submit answers**) to send all nonblank answers directly to that step's agent.
Partial answers are allowed. Submission uses Request changes: it saves a versioned feedback file containing the
questions and answers, resumes the agent when a session is available, and returns the revised artifact for review.
It does not approve or advance the step. Submission is available only for completed or failed agent steps while no
process is active. Drafts remain available after submission; the agent should mark answered decisions resolved in the
updated document. Unanswered decisions remain open.

All agents and roles, including critique and custom roles, receive the same decision format on initial and resumed
runs. Findings that require a human choice must include a decision in Review. Recommendations are allowed; approval
remains with the operator. Agents blocked on an answer should return an artifact with open decisions before continuing
dependent work. Free-form questions and native CLI question tools do not create miau answer fields.

Critique and review findings report severity (impact) separately from likelihood (chance of occurrence when the plan is
implemented or the implementation is applied and used). Each finding includes trigger conditions and evidence for both
assessments. Likelihood is high for expected issues in normal use, medium for plausible issues under specific conditions,
low for unlikely issues requiring unusual conditions, or unknown when evidence is insufficient. Unknown assessments
identify missing information or verification. These qualitative ratings help you prioritize findings; they never approve,
reject, or advance a workflow step. The shared output contract supplies this guidance even for existing customized roles.

A critique reports only problems that require a change to the plan: a realistic trigger, supported by inspected evidence,
that makes the plan miss the requested outcome or break something that works today. Small problems qualify with low
severity. By default it leaves out existing problems, hardening, extra test scenarios, and alternative designs, but it
reports one when evidence shows a concrete effect on the outcome or on working behavior. A critique without findings
is a normal result. A critique of a revised plan checks the earlier findings first and does not start a new search for
minor issues. These rules are also in the shared output contract, and they take precedence over a critic role that asks
for a broader list.

The output contract includes this decision format:

```markdown
# Review
## D1: Which storage format should we use?
Status: Open
Context: Settings must persist between runs.
Recommendation: TOML.

## D2: Should existing settings be migrated?
Status: Resolved
Answer: Keep the existing format; no migration.

# Handoff
Additional implementation details.
```

IDs stay stable within a workflow step's revisions. Only `## D<number>: Question` headings in Review with
`Status: Open` appear as answer fields; code examples and Handoff are ignored. Duplicate IDs or missing/invalid status
lines show an error; use `e` at the current gate to correct the artifact or `r` to request a corrected document.
Artifacts without this format retain the existing document views. Questions are re-read from disk before editing
and submitting. If the questions changed, miau asks you to review them again. Drafts attach to the full original
question text, so changed questions start with blank fields; earlier drafts remain preserved on disk.

Editing an artifact changes the document that subsequent agents read. Editing an implementation report does not change
implementation code, and saving does not approve the step.

After a successful discussion, **Back from discussion · update artifact?** opens with an editable request to incorporate
agreed changes. Press Enter to resume the agent and generate an updated artifact, `i` to edit the request, or Escape in
Normal mode to return to review. Nothing is sent until you press Enter. Discussion itself does not capture a new
artifact or advance the workflow; changes the interactive agent makes on disk remain visible even if you cancel the
update request. Session context supplies the discussion; miau does not forward a transcript. If the agent no longer
retains the agreement, include it in the request. A discussion that exits unsuccessfully surfaces an error and leaves
you at review. Failure to launch or restore the terminal exits miau with an error.

Press `f` and confirm to finish the run; miau preserves completed steps and marks every unfinished step as skipped.

Use Left and Right to move between the workflow's agents. The highlighted row is the agent being viewed; `>` still marks
the current workflow gate. Each agent's artifact and status remain available without changing workflow state. On a
completed or failed agent, press `r` to request changes from the prompt box and resume its captured session when
available. This re-queues that workflow step while preserving the results of later steps, which will be offered again in
order. Press `d` to open that agent's captured session interactively without changing workflow state.

When there are no open decisions, the project detail area starts with **Review summary**, showing the selected
step's `# Review` section. Press `v`
to cycle through **Review summary**, **Complete document** (the same review plus `# Handoff` details for the next
agent), and the project's live Git working tree. Use Up/Down or Page Up/Page Down to scroll document text when it
exceeds the pane. Old or incomplete artifacts without a separate review section show **Complete document**; `v` switches
directly between that document and Git changes, skipping the duplicate summary view. Editing still opens the single
canonical artifact, and the preview reloads after the editor returns. Feature documents include Objective, Scope,
Behavior, Tests, Assumptions, and References; implementation reports add Implemented plan. Review can span multiple
screens, with human decisions first. Critiques and reviews focus on findings and verification. Ordinary diagrams and Gherkin remain text, and scenarios are not automatically executed.
Every agent prompt includes a complete feature-document template, even with existing custom role files or a resumed
session. Planning and implementation revisions must return the full updated document, with concrete behavior and
Given/When/Then scenarios; verification results belong in Implemented plan. This structure lives in the run artifact
and does not require creating project files under `specs/`. These are agent instructions, not an automatic completeness
check: inspect the document and request changes at the human gate if the agent omits required content.
The output contract requests UML only when the workflow step or task explicitly asks for it. A `miau-graph` block in
Handoff adds the interactive [Diagram view](diagrams.md), with member compartments and connected
arrows on a stable canvas. Press `g` to open it directly; pan with `H`/`J`/`K`/`L` when the graph exceeds the viewport.
Left/Right browses workflow steps. Select classes with `j`/`k`,
cycle relationships with `}`, follow one with Enter, and return with Backspace. Press `n` to save a note on an element,
then `S` to submit all current diagram notes as Request changes.
Saving notes does not start an agent or approve the step. Approval remains the explicit `a` action.

For TypeScript projects, add a [diagram command step](configuration.md#add-a-typescript-diagram-step) to generate a
compiler-resolved module dependency or semantic type snapshot without an agent. In Diagram, use `j`/`k` to select a
node, Enter or
Backspace to navigate its hierarchy, `]` to cycle source references, and `o` to open the selected file in `$EDITOR`
once the process has stopped. The header shows the cited line; the editor opens at its default position. `R` reloads
the stored artifact, not the project source. Regenerate the artifact after source changes; browsing, opening files,
and reloading never approve the step. See the [diagram guide](diagrams.md) for extraction warnings and provenance.

The live Git tree marks added files in green, modified files in yellow, deleted files in red, and renamed files in cyan.
Use `j`/`k` or Up/Down to select a file and Page Up/Page Down to scroll its unified diff. This view reports all current
working-tree changes, including changes that existed before the run; it does not yet attribute files to an individual
run or workflow step.

Press `c` to switch the right pane between **Activity** and **References**. References shows a saved workflow document
in full, including plan points, critique findings, review findings, and decision IDs such as `D1` or `BR-3`. Press Tab to
focus that pane, then Left/Right to choose its step and Up/Down or Page Up/Page Down to scroll. The main document stays
in place for comparison. Tab back to the main pane to browse its steps independently. The reference step and scroll
position remain when switching to Activity and back; opening another run resets them.

The reference header identifies the step and artifact filename. `R` reloads the focused reference from disk; references
also reload after editor/discussion handoffs and when step output is saved. Steps without a saved artifact show an empty
state. References displays the current saved artifact, with manual browsing rather than automatic ID resolution.

Press `/` while a run is open to fuzzy-find across every step's saved artifact. Type space-separated terms in any order,
such as `br3 audit`; each term must match the line as a case-insensitive subsequence. Up/Down or Ctrl-p/Ctrl-n select
a result, Enter opens References at that step, scrolls the line to the top, and highlights it, and Esc closes the
finder. Results also include each step by name and artifact filename. The finder reads artifacts from disk when it
opens; choosing a result reloads that artifact again, so a line edited in between may shift.

The Activity pane follows the newest activity by default. Press Tab to focus it, then use Up, Down, Page Up, or Page
Down to browse its history; scrolling down returns toward the latest entry.

Starting a step automatically selects live agent output in the main pane, following new output as it arrives.
Before the first output, the pane shows a waiting message instead of the previous artifact. You can still use `v`
to inspect changes or Left/Right to view other steps. When the step finishes, its artifact and human decisions return.
While an agent is running, the output pane title reports its latest normalized activity, such as starting, thinking,
writing a response, using a tool, or changing a file. Workflow nodes use action-oriented states: `Working` means the
agent process is active, while `Waiting for you` means the artifact is ready and miau needs your decision. If a run
fails, its captured output remains visible under `Needs attention` instead of being replaced by an empty artifact.
An animated spinner beside `Working` in the flow list updates every 100 ms, even when the agent is quiet or you view
another step or the changes pane. It indicates that the UI is responsive; other node statuses remain still.

When a revisited step finishes, approving it queues the completed following step again, so a revised plan is critiqued
again before implementation.

From a project screen, press `b` to return to the initial run list. While an agent is running, stop it first; the
project screen remains visible so active work cannot be hidden accidentally. Press `x` and confirm with `y` to stop the
agent without quitting miau. The interrupted node remains at its decision gate.

Press `!` on the run list, at a gate, or while an agent is running to open your `$SHELL` (or `sh`) in the run's project
directory, or in the current directory from the run list. Use it for local setup that the agent cannot do, such as
`sudo -v`, then type `exit` or press Ctrl+D to return. A running agent keeps working while the shell is open: miau
still records its output, session, and completion, and the screen shows them when you return. The shell sets
`MIAU_SHELL=1` so your prompt can show that it is nested. miau does not send anything from the shell to the agent; the
agent only sees changes to shared state such as files or cached sudo credentials. Whether the agent can use a cached
`sudo` ticket depends on your sudoers `timestamp_type`; the default per-terminal ticket applies because the agent runs
on the same terminal. The shell's exit status is ignored.

### Commands the agent asks you to run

An agent has no terminal, so it cannot answer a `sudo` password prompt, and the Codex sandbox forbids `sudo` entirely.
When a step needs such a command, for example `sudo docker compose up -d`, the agent calls `miau ask -- <command>` and
waits. miau rings the terminal bell and replaces the key hints with a yellow notice:

```text
agent waits · press ! then run `miau op 1` for: sudo docker compose up -d
```

Press `!`. The shell banner shows every waiting request in full, with its working directory and the command lines that
answer it. In zsh and bash, `miau op` with the number of the oldest waiting request is already written at the first
prompt. Read the command, then press Enter to run it, or edit the line to refuse it. In other shells, type the line
yourself. miau does not fill the prompt again for other requests, or for requests that arrive while the shell is open:

| Command line | Result |
| --- | --- |
| `miau op` | Lists the waiting requests. |
| `miau op 1` | Runs request 1 on your terminal, so `sudo` can ask for your password. |
| `miau op 1 --deny "reason"` | Refuses request 1. Nothing runs, and the agent receives the reason. |

`miau op 1` shows the command's output, saves it as `requests/1.log` in the run directory, and gives the output and the
exit code to the waiting agent, which then continues its step. Type `exit` to return to miau. miau never runs a
requested command by itself, and a request can be answered only once.

The command line is shown with shell quoting, and control characters are escaped, so the text you read is the command
that runs. The arguments are executed directly, without a shell. A command with pipes or redirection therefore appears
as an explicit `sh -c '...'` request. Standard input stays connected to your terminal; standard output and standard
error pass through miau so that they can be saved, so a program that requires a terminal on its output may behave
differently.

The agent waits up to 9 minutes by default. After that, or when the agent stops, the request is withdrawn and `miau op`
refuses it; the agent then reports the command as not run and records an open decision. Press Ctrl+C during
`miau op 1` to interrupt the command: the agent still receives the partial output.

In UML class diagrams, `j`/`k` selects a class, `}` selects a relationship, Enter follows it, and Backspace returns.
Press `Esc` to return to the complete document view. Use uppercase `H`/`J`/`K`/`L` to pan and Home to reset. Left/Right keeps Diagram open while browsing the planning and
implementation steps, preserving the selected type when its stable ID exists in both artifacts. Press `p` or `r` to
return to the prompt and request changes without leaving Diagram. Older reports remain
readable; use Request changes to ask the agent for a version 2 class diagram with attributes and operations.
