# Condurence

A native Agentic Development Environment built with **Tauri v2** (Rust) and **React + TypeScript**. It combines:

- **Workspaces:** parallel, isolated `git worktree` workspaces with live diffs and PTY terminals (xterm.js).
- **Agent Orchestration:** a railway-style canvas (React Flow) where agent nodes are wired into routing rules (`delegates_to`, `verifies`, `escalates_to`) and executed through a local MCP router.

The topology is committed to each repository as `.orchestrator/graph.json`. Runtime telemetry lives in `~/.condurence/state.db`.

## Quick start

1. **Set up your machine** for [macOS](#macos) or [Windows](#windows).

2. **Install the agent CLIs you plan to use**, then sign in to each once from a terminal. Any install method works, as long as the binary is on your `PATH`:

   ```bash
   npm install -g @anthropic-ai/claude-code   # claude
   npm install -g @openai/codex               # codex
   npm install -g opencode-ai                 # opencode
   brew install --cask antigravity-cli        # agy (Gemini models), macOS
   ```

   On Windows, install `agy` with Google's Windows instructions for the Antigravity CLI.

   You can also sign in from the app: **Settings → Agents** has a tab for each CLI. For Gemini you can either sign in with your Google account through `agy` or save a Gemini API key there instead.

3. **Clone and run** (Terminal on macOS, PowerShell on Windows):

   ```bash
   git clone https://github.com/dJangg0/Condurence.git
   cd Condurence
   pnpm install
   pnpm tauri dev
   ```

   The first run compiles the Rust dependencies, which can take several minutes. Later runs start in seconds, and a Condurence window opens. The build output goes to `src-tauri/target/` (several GB per checkout). Deleting that folder is safe: the next run rebuilds it.

4. **Try it** on a git repository that has at least one commit, since a workspace branches from a commit:
   - **Workspaces:** open the repository, create a workspace from a branch name, then launch a Shell or an agent CLI inside it. The diff updates as files change.
   - **Agent Orchestration:** a repository with no topology yet opens with a default one (CEO / Architect, Senior Developer, Debugger & QA). Edit it, press **Save** (⌘S, or Ctrl+S on Windows) to write `.orchestrator/graph.json`, pick a root, enter a goal, and press **Run topology**. The root runs in an interactive terminal. Delegated agents appear as read-only streams, and you can inspect one by clicking its node. Approval gates appear in the run log panel.

## Setup

### Requirements

Both platforms need:

- Node.js 22+ and pnpm (`corepack enable` sets up pnpm)
- Rust stable, installed with `rustup`
- git
- Provider CLIs for the agents you use (`claude`, `codex`, `agy`, `opencode`) on your `PATH`. The Gemini provider runs Google's Antigravity CLI (`agy`), which replaced the Gemini CLI. Condurence wraps the CLIs you are already signed into; it does not call model APIs directly. The one credential it can keep is an optional Gemini API key, which goes in the OS credential store (macOS Keychain, Windows Credential Manager) and is handed to `agy` as `GEMINI_API_KEY`.
- Optional: GitHub CLI (`gh`) for the GitHub connection in the header. Sign in from the app, or run `gh auth login` yourself. Condurence reads sign-in state through `gh` and never sees your token.

### macOS

1. Install the Xcode Command Line Tools, which provide the C compiler and linker Rust needs:

   ```bash
   xcode-select --install
   ```

2. Install Node.js, pnpm and git, for example with [Homebrew](https://brew.sh):

   ```bash
   brew install node git
   corepack enable
   ```

3. Install Rust:

   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   source "$HOME/.cargo/env"
   ```

4. Open a new terminal and check each tool: `node -v`, `pnpm -v`, `cargo -V`, `git --version`.

Condurence imports your login shell's environment at startup, so CLIs installed through Homebrew, nvm, Volta or Cargo are found exactly as they are in your terminal.

### Windows

Windows 10 or 11, 64-bit.

1. Install the **Microsoft C++ Build Tools**: download [Build Tools for Visual Studio](https://visualstudio.microsoft.com/visual-cpp-build-tools/) and select the **Desktop development with C++** workload. Rust uses its linker and Windows SDK.
2. **WebView2** is built into Windows 10 (version 1803 and later) and Windows 11. On an older or stripped-down system, install the [Evergreen Bootstrapper](https://developer.microsoft.com/microsoft-edge/webview2/).
3. Install Node.js, git and Rust. With `winget` in PowerShell:

   ```powershell
   winget install OpenJS.NodeJS.LTS
   winget install Git.Git
   winget install Rustlang.Rustup
   ```

   Or use the installers from [nodejs.org](https://nodejs.org), [git-scm.com](https://git-scm.com) and [rustup.rs](https://rustup.rs). Keep Rust's default `x86_64-pc-windows-msvc` toolchain.
4. Open a **new** PowerShell window, so it picks up the new `PATH`, and enable pnpm:

   ```powershell
   corepack enable
   ```

   If this fails with a permission error, run PowerShell as administrator once for this command.
5. Check each tool: `node -v`, `pnpm -v`, `cargo -V`, `git --version`.

How Condurence behaves on Windows:

- **Shell tab:** opens PowerShell 7 (`pwsh`) when installed, else Windows PowerShell, else `cmd.exe`.
- **Agent CLIs:** found on your `PATH`, including npm's `.cmd` shims in `%APPDATA%\npm`. Restart Condurence after installing a CLI so it sees the new `PATH`.
- **Gates:** run through `cmd.exe` (see [Gates and retries](#gates-and-retries)).
- **Gemini sign-in:** each `agy` run links your `.gemini` credentials into its own home folder. Without Developer Mode, folders are linked as junctions and files as hard links, so no admin rights are needed.
- **Your data:** `%USERPROFILE%\.condurence`.

## Run

```bash
pnpm install
pnpm tauri dev          # launches the desktop app
pnpm tauri build        # production bundle
```

## Test

```bash
pnpm test                # frontend: topology conversion and validation
pnpm typecheck
cd src-tauri && cargo test
```

`cargo test` includes an end-to-end orchestration test. It runs the real PTY, loopback MCP server, `Condurence --mcp-bridge` stdio shim, router and state DB, with a Python stand-in for the `claude` CLI. It covers delegation, the isolated child worktree, the `maxRetries` budget, and approve and reject on approval gates.

To point Condurence at a specific CLI build, set `CONDURENCE_<PROVIDER>_BIN`, for example `CONDURENCE_CLAUDE_BIN=/opt/tools/claude`. The older `OPENCONDUCTOR_<PROVIDER>_BIN` names still work.

## Gates and retries

A delegated agent's `completed` report is a claim. The repository's **gates** decide whether it stands. Put them in `.orchestrator/gates.json`, which you commit with the topology:

```json
{
  "gates": [
    { "id": "typecheck", "command": "pnpm typecheck" },
    { "id": "test", "command": "pnpm test", "timeoutSec": 900 }
  ]
}
```

- Gates run in order in the child's worktree, after the child has exited. They stop at the first failure.
- A failing gate turns a `completed` report into `failed`. The gate's output is what the caller reads, and each gate run appears in the run log.
- With no file there are no gates. A report is then taken as written.
- Gate commands run through `sh -c` on macOS and Linux, and through `cmd.exe /c` on Windows, with the same trust as the agent CLIs. Only commit commands you would run yourself.
- For a repository used on both, write commands the two shells share: `npm test`, `pnpm typecheck && pnpm test`. Shell syntax such as `;`, `export X=1` or `$VAR` works only in `sh`.

Retries are counted per **task**, not per edge for the whole run:

- An agent can pass a `task_id` (letters, digits, `-` and `_`, up to 64 characters). Retries with the same id share one `maxRetries` budget. New work gets a new id.
- A call without an id counts against the caller's stream on that edge, as before.
- The same failure signature twice in a row **stalls** the task, and further attempts are refused until someone changes the plan. The signature is the failing gate and its last output line with digits masked, or the agent's own `failure_signature`.
- A named task whose gates passed is **accepted**, and retrying it under the same id is refused.

## Self-healing and resume

When something goes wrong inside a run, the runtime deals with it itself, and it never touches git to do so: it does not reset, pull or push.

- **Silent agents.** A delegated agent that prints nothing for 20 minutes, and is not waiting on a delegate of its own, is hung, for example on a prompt nobody can answer. The runtime stops it and fails the attempt with the signature `watchdog: no output`, so a second hang stalls the task. Set a different limit on an edge with its **Silence limit** (`silenceTimeoutSec` in `graph.json`). Zero or unset means 20 minutes. Each stop appears in the run log. The root session you converse with is interactive, so it is never stopped this way.
- **Attempts always end.** An agent that could not be started, because its worktree could not be made or its CLI was missing, fails the attempt with a `launch failed` signature that the caller can read. A handoff you reject returns its task to open. Either way the plan never shows a task running with nobody on it. A call that is missing a required field is refused before it costs an attempt. A provider's usage limit ("You've hit your 5-hour limit") is not counted as a failed attempt: the caller is told to stop and say when it resets.
- **Retries carry evidence.** A retry's prompt ends with what the previous attempt failed on: the failing gate's output, the merge conflict, or the agent's own account.
- **Resume.** When a run was interrupted, because the app quit, or stopped, **Resume last run** continues it as a new run. Its plan and each task's attempts and stall state are rebuilt from the earlier run's journal, so accepted tasks stay accepted. An attempt that was running when the run ended, or that Stop cut off, is not counted against its task. The orchestrator is told what was already done. The new run's integration branch starts from the earlier one's tip, so accepted work is still there. A run can be resumed once. Resuming is refused when the earlier run's merged work is on a branch that no longer exists, because it could not be carried over.

## Roles, plans and worktrees

- **Access.** Each agent has `access`: `read-write` (default), `verify` or `read-only`. A read-only agent cannot edit files or run commands. Claude runs with its edit and shell tools denied, and Codex in its read-only sandbox. Gemini and OpenCode have no read-only mode that is verified here, so for them the runtime's check is the only enforcement. A `verify` agent may run commands (installs, tests, end-to-end checks) but must not change a tracked file. After every read-only or verify run the runtime compares the worktree with its state before the run, and a change fails the attempt, whatever the agent reported. The default "Debugger & QA" is `verify`: it runs the checks and reports, and the developer makes the fix.
- **Sizing the goal.** The CEO sizes each goal before it acts. A trivial one (one command, a read, an answer, a small reversible edit) it does itself, with no plan and no child agent. One task of real work is delegated once, with no `plan_tasks` and no separate verify task. Several tasks, an ambiguous goal or large destructive work get a short plan in words first, then `plan_tasks` once you agree. Installs, global tools and anything outside the repository are always delegated.
- **Plan first.** Tick **Plan first** on the canvas to make the CEO propose a plan and wait for your approval before it acts, whatever the goal's size: `--permission-mode plan` on Claude and `--mode plan` on Antigravity, and a plan in words on Codex and OpenCode. It is off by default, and a resumed run never asks again, because its plan is restored. Only one run can be live in a workspace at a time.
- **Actions.** Create PR, resolving conflicts and Review each open an agent in the workspace. Which agent (Claude Code, Codex, Gemini or OpenCode), model and reasoning effort it uses is set once in **Settings → Actions** and applies in every repository. It is separate from the agents on the canvas. Resolving conflicts uses the Create PR choice. The review drawer shows the reviewer but does not change it.
- **Models.** A node's model is passed to its CLI as one argument, so it must be one word of up to 120 characters. Whether the CLI knows the name is for the CLI to decide when the run starts. For Codex, OpenCode and Antigravity the inspector warns when a name is not in the list the CLI reports. Claude's list is curated, so Claude names are not checked.
- **Plans.** The orchestrator can call `plan_tasks` to set the tasks, in order, with what each depends on. Once a run has a plan, a delegated task waits until the tasks it depends on are accepted. A `task_id` the plan does not list yet is added to it as it starts, and a call with no id is not part of the plan. A started task keeps its state through a replan, and a task that has started cannot be dropped.
- **Worktrees.** An isolated agent works in its own branch. Its accepted work is committed and merged into the run's integration workspace, one merge at a time, and the next isolated agent starts from that workspace's tip. These helper worktrees belong to the workspace the run was started from: they live in `.worktrees/.runs/<run>/`, are not listed as workspaces, and their branches are named after a champion (the journal records the integration branch as `into`). When the run finishes, the integration branch is merged into the workspace the run was started from, and the helper worktrees and their branches are removed. A merge that cannot be made is aborted and its branch kept, as the journal's `landing` event says. A stopped run removes its helper worktrees but keeps the integration branch, so a resume can continue from it. A conflicting merge fails the attempt and names the files, so a retry under the same `task_id` starts from the current tip. A shared agent writes directly in its caller's worktree. A shared worktree takes one writer at a time: a second writer is refused while the first runs, and readers cannot share it with a writer.
- **The run log.** The Tasks tab on the orchestration canvas shows the plan, each attempt with its budget, its state, why a call was refused, the signature of a repeated failure, and the merge result.

## Evals

The runtime is checked by a fixed suite of scripted scenarios that run through the real router with a test double for the CLI:

```bash
cd src-tauri && cargo test --test orchestration_e2e eval_suite -- --nocapture
```

It prints a table of calls, refusals, completions, failures, accepted and stalled tasks, gate failures and merges for each scenario, and writes `condurence-evals/report.json` to the temp directory. Each scenario is also checked against its expected outcome, so a change that alters the runtime's behaviour fails the suite.

The live version uses the real provider CLIs on a repository with a seeded bug. It spends your provider subscription, so it does not run by default:

```bash
cd src-tauri && cargo test --test orchestration_e2e live_eval -- --ignored --nocapture
```

## Where things live

| What | Where |
| --- | --- |
| Topology | `<repo>/.orchestrator/graph.json` (commit this file) |
| Workspaces | `<repo>/.worktrees/` (hidden from `git status` through `.git/info/exclude`) |
| Repo-local skills | `<repo>/.orchestrator/skills/<name>.md`, falling back to `~/.openconductor/skills/<name>.md` |
| Run telemetry | `~/.openconductor/state.db` |
| Run scratch files | `$TMPDIR/openconductor/<run-id>/`, removed when the run stops |

## Troubleshooting

- **"'claude' was not found on your PATH":** Condurence imports your login shell's `PATH` at startup. Check that the CLI runs in a new terminal, then restart the app. To pin a binary instead, set `OPENCONDUCTOR_<PROVIDER>_BIN`, for example `OPENCONDUCTOR_CLAUDE_BIN=/path/to/claude pnpm tauri dev`. The providers are `CLAUDE`, `CODEX`, `AGY` (the Gemini provider) and `OPENCODE`. The GitHub CLI pins the same way, with `OPENCONDUCTOR_GH_BIN`.
- **Rust build fails on macOS:** run `xcode-select --install`, then open a new terminal.
- **`link.exe` not found, or "linker `link.exe` failed" on Windows:** the C++ Build Tools are missing. Install the **Desktop development with C++** workload (see [Windows](#windows)), then open a new terminal.
- **`pnpm`, `cargo` or an agent CLI is not recognized on Windows:** the installer changed `PATH` after your terminal or Condurence started. Open a new PowerShell window, and restart Condurence.
- **The window opens blank on Windows:** WebView2 is missing. Install the Evergreen Bootstrapper (see [Windows](#windows)).
- **Port 1420 is in use:** another dev server is running. Stop it, because Vite is set to `strictPort`.
- **Workspace creation fails in a new repository:** make at least one commit first.

## Specification

The baseline requirements for the multi-agent orchestration subsystem are in [`docs/SRS-multi-agent-orchestration.md`](docs/SRS-multi-agent-orchestration.md) (`OC-SRS-MAO-001`, ISO/IEC/IEEE 29148 structure). Requirement IDs such as `FR-EDGE-02` are the reference for tests and changes.

## Architecture

| Area | Location | Responsibility |
| --- | --- | --- |
| Topology schema | `src-tauri/src/graph`, `src/types/orchestration.ts` | Canonical `graph.json` contract, validation, atomic save |
| Git | `src-tauri/src/git` | Worktree lifecycle, per-repo mutation locks, structured diffs, debounced watcher |
| GitHub | `src-tauri/src/github` | Account state via `gh`, linking a repository by its `origin` GitHub remote, sign-in through `gh auth login` |
| Terminals | `src-tauri/src/pty` | portable-pty sessions, 256 KB replay ring, process-group teardown |
| Orchestration | `src-tauri/src/mcp` | Graph-to-MCP compiler, stdio bridge, loopback server, handoff router |
| Persistence | `src-tauri/src/runtime/state_db.rs` | SQLite (WAL): repos, runs, journaled events, PTY sessions |
| UI | `src/components`, `src/App.tsx` | Workspace view, orchestration canvas, inspector, terminal and diff panes |

Each delegated handoff runs headless in a visible PTY with an injected `report_task_result` tool. The caller's `tools/call` stays pending until the child reports or exits, and then returns the summary, exit code and `git diff --stat`.

## Status and known limits

- **Provider adapters:** flags for Claude, Codex, Gemini and OpenCode were checked against each CLI's `--help` output and, for the environment variables, against the CLI sources. No live run against an authenticated subscription has been done yet.
- **Permissions in delegated runs:** headless Claude uses `--permission-mode acceptEdits`, so shell commands such as test runs may be denied. Headless OpenCode uses `--auto`, and headless Antigravity uses `--dangerously-skip-permissions`, which auto-approve every permission request. Worktree isolation limits the blast radius, but this is a real trust decision.
- **Gemini sign-in:** Google ended "Sign in with Google" for the Gemini CLI on June 18, 2026, so the Gemini provider now runs `agy`. Sign in by running `agy` once from a terminal, or from **Settings → Agents → Gemini**, which also takes a Gemini API key. With a key saved, every `agy` run, terminal and model list gets `GEMINI_API_KEY` and `--settings {"modelProvider":"gemini"}`, the per-session switch `agy`'s changelog documents for the Gemini API, and the Google sign-in is not used. Sign-in state comes from `agy usage`. Each `agy` run gets an ephemeral `HOME` whose `.gemini` symlinks your credentials and merges Condurence's MCP bridge into `config/mcp_config.json`, so `plan_tasks` and `delegate_to_*` are available to an Antigravity CEO too. The `HOME` lookup was checked against `agy mcp list`.
- **Windows:** type-checked for `x86_64-pc-windows-msvc`, but not yet run on a Windows machine. Process-tree teardown uses `taskkill /T` rather than Job Objects, and `.cmd` shims are launched through `cmd.exe`.
- **Resume:** a resumed run starts a new orchestrator session. The earlier conversation is not carried over, so the orchestrator relies on the summary the runtime gives it. The watchdog counts any terminal output as activity, so an agent that keeps redrawing a spinner while it is hung is not stopped.
- **Escalation:** the root orchestrator is interactive, so `escalates_to` into the root starts a fresh headless instance of the root's provider with the escalation context.
- **Merging:** squash-merged branches are not ancestors of their target, so `git branch -d` keeps them. Removing a workspace therefore never discards unmerged work.
