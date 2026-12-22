# Configuration

[Back to README](../README.md)

On first launch, miau creates missing `agents.toml`, `workflow.toml`, and `roles/` files in the platform user
configuration directory (`${XDG_CONFIG_HOME:-$HOME/.config}/miau/` on Linux). Existing files are never overwritten,
including after reinstalling.

## Configure agents

Edit `agents.toml` in the user configuration directory to define each external agent command. The generated file
includes Claude Code and Codex examples:

```toml
[claude]
bin = "claude"
effort = "high"
args = ["--model", "claude-opus-5-6", "--effort", "{effort}", "--permission-mode", "acceptEdits", "--allowedTools", "Bash(git status:*) Bash(git diff:*) Bash(git log:*) Bash(git show:*) Bash(ls:*) Bash(head:*) Bash(tail:*) Bash(wc:*) Bash(echo:*) Bash(miau ask:*) Bash(pnpm run:*) Bash(npm run:*) Bash(yarn run:*) Bash(bun run:*) Bash(pnpm test:*) Bash(pnpm test:unit:*) Bash(pnpm test:integration:*) Bash(pnpm test:e2e:*) Bash(pnpm test:file:*) Bash(pnpm lint:*) Bash(pnpm lint:server:*) Bash(pnpm tsc:*) Bash(pnpm prettier:*) Bash(pnpm style:fix:*) Bash(pnpm build:*) Bash(pnpm quality:local:*) Bash(pnpm coverage:unit:*) Bash(pnpm coverage:gate:*) Bash(pnpm crap:*) Bash(pnpm crap:coverage:*) Bash(pnpm crap:report:*) Bash(pnpm crap:check:*) Bash(pnpm dry:*) Bash(pnpm mutation:*) Bash(pnpm mutation:changed:*) Bash(node --run:*) Bash(npx jest:*) Bash(npx tsc:*) Bash(npx eslint:*) Bash(./node_modules/.bin/tsc:*) Bash(../node_modules/.bin/tsc:*) Bash(./node_modules/.bin/prettier:*) Bash(../node_modules/.bin/prettier:*) Bash(./node_modules/.bin/eslint:*) Bash(../node_modules/.bin/eslint:*) Bash(npx stylelint:*) Bash(pnpm stylelint:*) Bash(.venv/bin/pytest:*) Bash(.venv/bin/python -m pytest:*) Bash(.venv/bin/dagster definitions validate:*) Bash(pytest:*) Bash(python3 -m py_compile:*) Bash(docker compose -f /home/david/Work/odoo/docker-compose.yml run --rm odoo odoo -d test:*) Bash(rsync -a --delete --exclude=__pycache__ /home/david/Work/sn-odoo/:*)", "-p", "{prompt}", "--output-format", "stream-json", "--verbose"]
resume_args = ["--resume", "{session}"]
discuss_args = ["--resume", "{session}"]
parser = "claude"

[codex]
bin = "codex"
effort = "medium"
args = ["exec", "--json", "--model", "gpt-6.2-sol", "-c", "model_reasoning_effort=\"{effort}\"", "{prompt}"]
resume_args = ["resume", "{session}"]
resume_insert_at = 1
schema_args = ["--output-schema", "{schema}"]
discuss_args = ["resume", "{session}", "--no-daemon"]
parser = "codex"
```

`bin` may be a command on `PATH` or an absolute executable path. Arguments can use the `{prompt}`, `{session}`,
`{schema}`, and `{effort}` placeholders. The optional `effort` value is shown beside the current agent on the main run
list and selected-run summary. Existing configurations without that field remain compatible; miau recognizes Claude's
`--effort` argument and Codex's `model_reasoning_effort` override. The `parser` must currently be either `claude` or
`codex`.

The main run list and selected-run summary also show the model supplied through `--model` in the agent's `args`.
This is the requested model from the loaded configuration, including aliases such as `opus`; it is not a model
version confirmed by the provider or a historical record of earlier attempts. Restart miau after changing the file.
When no explicit model is configured, the label shows only the agent and any configured effort.

The `--model` value is the default for every step. To use a different model for one step of a run, press `m`; see
[Using miau](usage.md). miau replaces the value after `--model` in `args`, or adds `--model <model>` before the prompt
when `args` has no `--model`. The labels then show the model of the step.

The step popup offers a list of models for each agent. Without a `models` key, the list contains the latest models of
the provider of the `parser`: `claude-fable-5-2`, `claude-opus-5-6`, `claude-opus-5-5`, `claude-sonnet-5-6`, and
`claude-sonnet-5-5` for `claude`, and `gpt-6.2-sol` and `gpt-6.2-astra` for `codex`. To offer other models or aliases,
set `models` for the agent:

```toml
[claude]
models = ["claude-fable-5-2", "opus", "sonnet"]
```

The `models` list replaces the built-in list. If the `--model` value in `args` is not in the list, miau shows it first,
so that you can always return a step to the configured model. Update the built-in list in miau, or set `models`, when a
provider releases new models.

The effort of an agent is the default for every step. To use a different effort for one step of a run, press `e` in
the step popup. When `args` use the `{effort}` placeholder, miau puts the effort of the step there. Otherwise miau
replaces the value after `--effort` or the Codex `model_reasoning_effort` override, or adds the option of the parser
before the prompt: `--effort <effort>` for `claude` and `-c model_reasoning_effort="<effort>"` for `codex`.

Without an `efforts` key, the list of effort levels contains the levels of the provider of the `parser`: `low`,
`medium`, `high`, `xhigh`, and `max` for `claude`, and `minimal`, `low`, `medium`, `high`, and `xhigh` for `codex`. To
offer other levels, set `efforts` for the agent:

```toml
[codex]
efforts = ["low", "medium", "high"]
```

The `efforts` list replaces the built-in list. If the configured effort is not in the list, miau shows it first.

The bundled Claude allowlist permits every script in the project's `package.json` through `pnpm run <script>`,
`npm run <script>`, `yarn run <script>`, and `bun run <script>`. This includes scripts that deploy, publish, or change
data, so check the scripts of a project before you start a run there. The output contract tells each agent to use the
`run` form, because the short form `pnpm <script>` needs its own entry. An entry such as `Bash(pnpm:*)` would also
permit `pnpm install`, `pnpm dlx`, and `pnpm publish`, so the allowlist does not contain it. A script that needs `sudo`
still goes to the operator through `miau ask`.

The allowlist also names the short forms for project quality analysis in every task: `pnpm quality:local`,
`pnpm coverage:unit`, `pnpm coverage:gate`, `pnpm crap`, `pnpm crap:coverage`, `pnpm crap:report`,
`pnpm crap:check`, `pnpm dry`, `pnpm mutation`, and `pnpm mutation:changed`. These permissions also apply
when resuming a task. The target project must provide the scripts and their dependencies; miau does not install
or automatically run them. Follow that project's quality-analysis instructions when interpreting reports.
Baseline-refresh scripts have no short-form entry, but the `run` form permits them. Codex continues to use its own
configured permission policy: its sandbox must permit the file writes and network access that a script needs.

A `Bash(pnpm test:*)` entry matches `pnpm test` and its arguments only; it does not match a script such as
`pnpm test:unit`. The bundled allowlist therefore names `pnpm test:unit`, `pnpm test:integration`, `pnpm test:e2e`,
`pnpm test:file`, and `pnpm lint:server` explicitly for the short form. These entries also permit
`cd <project> && pnpm test:unit` when miau starts in a directory that contains several projects.

The bundled allowlist also permits the `tsc`, `prettier`, and `eslint` binaries of the project through
`./node_modules/.bin/` and `../node_modules/.bin/`. The `../` form lets Claude run a check from a workspace package,
for example `cd client && ../node_modules/.bin/tsc --noEmit`. Claude matches the command text, so a call through an
absolute path still needs approval.

`Bash(miau ask:*)` lets Claude ask the operator to run a command that needs `sudo` or another privilege; see
[Commands the agent asks you to run](usage.md#commands-the-agent-asks-you-to-run). The entry permits only the request:
the operator still reads and runs each command. Codex needs no entry, because `miau ask` works inside its read-only
sandbox. miau sets `MIAU_OPERATOR_DIR` for the agent process and for the `!` shell; an agent CLI that removes
environment variables from its tools must keep this one. `miau` must be on the agent's `PATH`.

Codex's `discuss_args` include `--no-daemon`. Without it, the interactive session attaches to the shared Codex
background server, which keeps the session open for 60 seconds after the discussion closes. A step that resumes
the session in that time fails with `thread <id> already has an active writer`, so the update request after
a discussion and each retry fail until the server releases the session. With `--no-daemon` the session closes
when the discussion exits.

Existing installations retain their configuration. Add the corresponding `Bash(<command>:*)` entries to Claude's
`--allowedTools` argument in your installed `agents.toml`, then restart miau to load the updated permissions. Also
add `--no-daemon` to Codex's `discuss_args` there.

## Configure the workflow

Edit `workflow.toml` to choose the ordered, human-gated steps. An agent node selects an entry from `agents.toml`, reads
its role prompt from `roles/`, and writes an artifact into the run directory:

```toml
[[nodes]]
name = "plan"
agent = "claude"
session_group = "delivery"
role = "planner"
writes = "plan.md"

[[nodes]]
name = "critique"
agent = "codex"
session_group = "assurance"
role = "critic"
writes = "critique.md"

[[nodes]]
name = "implement"
agent = "claude"
role = "implementer"
writes = "implementation.md"

[[nodes]]
name = "review-functionality"
agent = "codex"
role = "functional-reviewer"
writes = "review-functionality.md"

[[nodes]]
name = "review-architecture"
agent = "codex"
role = "architecture-reviewer"
writes = "review-architecture.md"
```

Role files are plain Markdown instructions named after the workflow role, such as `roles/planner.md` for `role =
"planner"`.

The default workflow reviews the implementation in two specialized steps. The functional review compares the code
with the Behavior and Tests sections of the plan, reports findings as `F-1`, `F-2`, and so on, and proves each finding
with a failing regression test. The architecture review compares the code with the agent instructions and architecture
documents of the target project, reports findings as `A-1`, `A-2`, and so on, and cites the rule that the code breaks.
Each role reports only its own kind of finding. The architecture review requests only changes that keep the behavior,
and reports a probable behavior defect as a human decision instead of examining it. The rules that both reviews share,
such as changes limited to tests, live in the built-in output contract, so custom review roles get them too. A rework
for an architecture finding returns to the architecture review without running the functional review again; see
[Using miau](usage.md#rework-returns-to-the-review-that-caused-it).

First launch installs `roles/functional-reviewer.md` and `roles/architecture-reviewer.md` when they are missing, but an
existing `workflow.toml` is never changed. To use the two reviews in an existing installation, replace its `review`
node with the two nodes above. The single `reviewer` role remains available for workflows that keep one review.

Every task-agent prompt instructs the agent to develop on the current branch and to create or switch branches only
when explicitly requested by the human. This applies to custom roles and resumed sessions as well.

Each agent returns one Markdown artifact with `# Review` and `# Handoff` sections. Plans use a feature document in
Review: Objective, Scope (in/out), Behavior, Tests (Unit/Integration/E2E Given/When/Then scenarios with stable IDs),
Assumptions, and References. Implementation reports describe the delivered feature using the same sections and add
Implemented plan with shipped changes, design decisions, deviations, changed files, and verification results. The
approved upstream plan stays intact. Critiques and reviews use Findings, Verification, and References instead of
repeating the feature. Human decisions appear before these sections using the dedicated decision format.

Documents have no one-screen limit or mandatory file tree. Handoff adds only information needed by the next agent
and the observed implementation diagram when applicable. Run metadata stays in miau rather than YAML frontmatter.
This output contract is built into prompt assembly, so it also applies to existing user role files without
overwriting them.

Later agents receive an index of completed upstream artifact paths, using their current versions, plus a feedback
reference when revisiting a step. They are instructed to read relevant artifacts from disk, including the plan before
implementation or review. Reports and transcripts are not embedded in the handoff prompt. Referenced file reads still
consume tokens; savings depend on which material the agent needs. No additional summary model call is made.

`session_group` is optional. A node with a group resumes the latest captured session from an earlier node that has both
the same group and the same configured agent. Nodes without it start a fresh session, and re-running a node still
resumes that node's own session. In the default workflow, implementation and both reviews start fresh sessions and
read the approved plan from disk. Custom steps can continue planning through the `delivery` group or critique through
the `assurance` group. To use the fresh implementation default with an existing configuration, remove the
`session_group` setting from the `implement` node in your installed `workflow.toml` before creating a run.

New runs copy the agent and `session_group` of each node. The step popup (`m`) changes them for one run only; see
[Using miau](usage.md). It does not change `workflow.toml`.

Session reuse avoids some repeated repository discovery and can improve prompt cache hits, but it does not make the
earlier transcript free: that history still occupies context and may be reprocessed after cache expiry or CLI changes.
Use a group for closely related steps and leave unrelated or independence-sensitive steps fresh.

Agent artifacts are append-only. Re-running a completed node keeps its prior output and writes the next version beside
it, such as `plan_v2.md` and `plan_v3.md`. The run state and later workflow nodes use the newest version.

## Add a TypeScript diagram step

Insert this command node after implementation and before the final agent review to generate a deterministic graph of
the changed TypeScript files and their directly related types:

```toml
[[nodes]]
name = "impacted-diagram"
command = ["miau", "diagram", "typescript", "--scope", "types", "--changed", "--project", "tsconfig.json", "--root", "."]
writes = "impacted-diagram.md"
```

`--changed` reads Git's working-tree status, including staged, unstaged, and untracked files. The graph contains those
TypeScript files, their supported top-level types, and types with a direct relationship to a changed type. It does not
include second-degree relationships. Deleted files are omitted. Git must be available, and the command analyzes the
full selected TypeScript project to resolve relationships before narrowing the graph. The fingerprint covers the
compiler inputs and selected changed files. If no TypeScript files changed, the step writes a short “no diagram
applies” artifact and completes normally. Existing unrelated edits are included because miau does not attribute Git
changes to a specific workflow step.

Changed paths are restricted to `--root` and normalized relative to it, including when the project is inside a larger
Git repository. Renames use their destination paths. Node and relationship limits apply to the filtered graph, so
unrelated types do not exhaust its display limits. If the project is not a Git worktree, the step emits an explanatory
artifact without a graph and returns to human review. This means the changed files could not be determined; it does
not assert that there were no changes. Missing Git and other Git errors remain failures.

Remove `--changed` to generate the full project graph. The default scope is `modules`; `--scope types` selects
compiler-derived classes, interfaces, enums, inheritance, implementations, associations, and operation dependencies.

The command runs in the project's directory. Install `miau` and Node.js 18+ on `PATH`, and install the project's locked
dependencies, including TypeScript 5.6–6.x. Omit `--output`: miau captures stdout as the node's versioned artifact.
Command nodes need no `agent` or `role`; this one uses no model or API key. Workflow changes apply to newly created
runs. The checked-in default workflow does not include this step. Add it to your workflow after implementation; miau
preserves existing user workflow files instead of overwriting them.

Start the step with `s`, inspect its report and Diagram view with `v`, then approve with `a` when ready to continue.
Completion of extraction does not approve the result. Keep `--root` as the run's project directory so source links
resolve correctly. For a monorepo, choose a leaf config such as `packages/app/tsconfig.json` rather than a config with
project references. See the [diagram guide](diagrams.md) for scope, warnings, and deterministic output guarantees.

An existing agent step may also run the extractor and include its generated graph in its report. The agent chooses
the config and explains the results; the compiler determines the observed relationships. Preserve generated metadata
and regenerate from source instead of asking an agent to repair individual edges. Proposed designs belong in a
separate diagram marked `proposed`.

## Override configuration paths

The generated user configuration is the default. For a temporary or project-specific setup, override any location
explicitly:

```sh
miau \
  --agents ./miau-config/agents.toml \
  --workflow ./miau-config/workflow.toml \
  --roles ./miau-config/roles \
  --runs ./.miaus
```
