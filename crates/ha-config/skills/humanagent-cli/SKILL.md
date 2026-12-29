---
name: humanagent-cli
description: "Global humanagent CLI reference for terminals, CI, scripts, and external agents: query/create workspaces, dispatch bugs, send tasks, and poll status."
disable-model-invocation: true
user-invocable: true
---

# HumanAgent Global CLI Reference (`humanagent-cli`)

> Scope: For external terminals, scripts, `cron`/`launchd`, CI webhooks, and external agents. Internal HumanAgent roles (`CEO` / `Explicit` / `Implicit`) must call built-in kernel primitives (`checkpoint.op`, `swarm.send`, `ledger.op`) directly instead of shelling out to `humanagent`.

## Single Entry Point

- Invoke `humanagent` directly from `PATH` (equivalent to `humanagent-rs`); never hardcode `/opt/homebrew/bin/humanagent` or user home binary paths.
- Connects directly to local daemon `http://127.0.0.1:10086` (bypasses local proxies); all subcommands support `--json`.

## Standard 3-Step External Pipeline: Query/Create Workspace -> Dispatch Bug -> Collect Resolution

### Step 1: Query Existing Workspaces & Projects

```bash
humanagent workspaces --json
humanagent workspace list --cwd /abs/path/to/repo --json
humanagent workspace list --q my-repo --json
humanagent workspace show my-repo --json
humanagent workspace show /abs/path/to/repo --json
```

### Step 2: Idempotently Register Workspace if Missing

- `--cwd` must be an absolute path; repeated `workspace create` calls on the same `cwd` return the existing workspace idempotently.
- Pass `--mkdir` if the directory does not exist yet (Fail-Closed otherwise); use `workspace create-project` to add a sub-project under an existing workspace.

```bash
humanagent workspace create --cwd /abs/path/to/repo --name my-repo --json
humanagent workspace create --cwd /abs/path/to/new-repo --name new-repo --mkdir --json
humanagent workspace create-project /abs/path/to/repo --name sub-project --json
```

### Step 3: File & Dispatch Bug to Project Explicit Coordinator and Read Resolution

`--project` (`-p`) accepts `projectId`, project name, workspace name, or absolute `cwd`:

```bash
humanagent bug create \
  --project /abs/path/to/repo \
  --title "Issue title" \
  --description "One-line problem and objective summary" \
  --file /abs/path/to/analysis.md \
  --feedback "Report root cause, fix commit, verification proof, and open risks" \
  --severity p1 \
  --source external-agent \
  --dispatch \
  --json

# Read Bug status, linked task IDs, evidence, notes, and resolution:
humanagent bug show BUG-xxxx --json
humanagent status --project /abs/path/to/repo --json
humanagent history --project /abs/path/to/repo --limit 20 --json
```

## Messaging Rules: Short Directives vs. Large Documents (`humanagent send`)

### 1. Short Directives (Inline)

```bash
humanagent send routecodex "Check mainline build health and report"
humanagent send "Summarize active blockers across all projects"
humanagent send ceo "Create a new workspace"
humanagent send routecodex "Report latest commit verification status" --wait
```

### 2. Long Specs / Handoffs / Reports (Use `--file`, NEVER Pipe Large Files via `--stdin`)

For local Markdown/text specs larger than a few lines:
- Never run `humanagent send ... --stdin < big-doc.md` (bloats interactive context and risks synchronous intake timeout).
- Always pass `--file <abs_path>` (optionally paired with `-m "one-line summary"`) so the target `:explicit` coordinator reads the file on demand via `read_file`.

```bash
humanagent send routecodex --file /abs/path/to/handoff.md -m "Execute mainline delivery per handoff doc"
humanagent send --project routecodex --file /abs/path/to/spec.md --json
```

## Common Queries & Bug Lifecycle Commands

```bash
humanagent projects --json
humanagent bug list --project humanagent
humanagent bug dispatch BUG-proj-787818a8-0001 --actor external-agent
humanagent bug close BUG-proj-787818a8-0001 --resolution "Fixed and verified (PR #123)"
humanagent bug reopen BUG-proj-787818a8-0001 --reason "Regression reproduced"
```

## Boundary Rules

1. External CLI targets `ceo` or `<projectId>:explicit` only—direct delivery to `:implicit` or `:memory` is rejected.
2. `humanagent send` and `humanagent bug create --dispatch` auto-wake idle sessions or steer active sessions without manual status polling.
