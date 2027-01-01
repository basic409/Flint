# Flint CLI Reference

**English** &nbsp;|&nbsp; [简体中文](zh-CN/CLI.md)

`flint` is a thin terminal client for the local `flint-daemon`. It shares sessions, workspaces, approvals, usage totals, and running tasks live with the desktop workbench. Use `--json` for machine-readable diagnostics and aggregate usage reports.

---

## Quick Start

### 1. Ensure the Daemon Is Running

Launch the Flint desktop app, or start the headless daemon in a terminal:

```bash
flint-daemon desktop-serve &
flint status
```

> **Windows Note**: `flint.exe` in the root install directory launches the desktop UI; the CLI binary is `bin\flint.exe` (available globally as `flint` when added to `PATH`).

### 2. Run Your First Turn

Configure at least one provider and model before sending. Prompts are always read from `stdin`:

```bash
# Register a workspace and create a session
flint add-workspace /path/to/repo
flint new 1

# Stream a plain-text reply
echo "Summarize this repository's module boundaries" | flint send chat-1 --text

# Run Planner + Executor orchestration in workspace Full-Auto mode
echo "Locate and fix the failing unit tests" | flint send chat-1 --planner --full-auto --text
```

---

## Command Reference

### Service

| Command | Description |
| --- | --- |
| `flint doctor [--json]` | Check local storage, SQLite, daemon connectivity, Git and configuration counts offline. Warnings and errors return exit code 1. |
| `flint status` | Check daemon connectivity, CLI version, active session count, and workspace count |
| `flint server-info` | Print running daemon version, executable path, and PID |
| `flint daemon-stop [--force]` | Gracefully stop the daemon (refuses if tasks are active unless `--force` is passed) |

### Workspaces & Sessions

| Command | Description |
| --- | --- |
| `flint workspaces` | List registered workspaces |
| `flint add-workspace <ABS_PATH>` | Register a local project directory (absolute path required) |
| `flint remove-workspace <WORKSPACE_ID> --confirm` | Unbind a workspace (preserves source files on disk) |
| `flint sessions [--archived] [--before N]` | List active or archived sessions with pagination |
| `flint new [WORKSPACE_ID]` | Create a session (omit workspace for a chat-only session) |
| `flint rename <SESSION> <TITLE>` | Rename a session |
| `flint archive <SESSION> [--undo]` | Archive or restore a session |
| `flint pin <SESSION> [--undo]` | Pin or unpin a session |
| `flint delete <SESSION> --confirm` | Permanently delete local session history (preserves disk files) |
| `flint search <QUERY> [--workspace ID] [--limit N] [--text]` | FTS5 full-text search across session titles and messages |
| `flint sessions export <SESSION> [--format md\|txt\|json] [--output FILE] [--force] [--include-tools] [--include-thinking]` | Export a redacted transcript in chronological order. The default is Markdown on stdout, with tool summaries and recorded thinking omitted. |
| `flint export <SESSION> [--format markdown\|json] [--output FILE]` | Export a redacted session transcript (defaults to Markdown) |

Use `sessions export` on an idle session. It publishes the completed file atomically and requires `--force` to replace an existing file. The legacy `export` command still replaces an existing file and includes tool summaries. Review exports before sharing.

### Sending, Streaming & Metering

| Command | Description |
| --- | --- |
| `flint send <SESSION> [--planner\|--cli] [--full-auto\|--mode MODE] [--detach] [--text]` | Read a prompt from `stdin` and run a turn |
| `flint history <SESSION> [--before N]` | Page through recent turns |
| `flint events <SESSION> [--after N] [--follow]` | Read or tail session events as JSONL |
| `flint terminal <SESSION> <TURN_ID> [--follow]` | Read or tail hosted terminal output |
| `flint usage [--days N] [--json]` | Summarize local sessions, messages, requests, tokens and charges. `flint stats` accepts the same options. |
| `flint usage <SESSION>` | Print cumulative session token and cost totals |
| `flint cancel <SESSION> <TASK_ID>` | Request cancellation of a running task |

Aggregate usage works with the daemon stopped. All-time counts include empty sessions. A positive `--days N` selects sessions with turns started in the last N × 24 hours and excludes undated turns. Each nonempty user or assistant message counts once. Each request contributes its latest snapshot. Missing token totals appear as `null`. Known costs include zero and are grouped by original currency and confidence. Requests without prices are counted separately in `costs.unknown_pricing_requests`.

**Key `send` flags:**
- `--planner` / `--cli`: Select Planner–Executor orchestration or a registered external CLI (defaults to the session executor model).
- `--mode <ask\|plan\|sandbox-auto\|full-auto>`: Set the turn's permission policy (`--full-auto` is shorthand for `--mode full-auto`).
- `--text`: Stream reply text directly to `stdout` while writing progress, approval prompts, and errors to `stderr`.
- `--detach`: Return immediately with a JSON receipt (`session_id`, `task_id`, `after`) while the task runs in the background. Pressing `Ctrl+C` detaches without cancelling the task.

### Approvals, Diffs & Rollback

| Command | Description |
| --- | --- |
| `flint approve <SESSION> <TASK_ID> <REQUEST_ID> --allow-once \| --deny` | Disclose and resolve a single approval request |
| `flint changes <SESSION> [--before N]` | Inspect changed files, diffs, and worktree bindings |
| `flint check-worktree <SESSION> <TURN_ID>` | Verify worktree files against recorded native edits |
| `flint undo <SESSION> <TURN_ID> [--confirm]` | Preview affected files, or roll back via turn snapshots with `--confirm` |

### Git Worktree Delivery

| Command | Description |
| --- | --- |
| `flint git branches <WORKSPACE_ID>` | List local and remote branches |
| `flint git remotes <WORKSPACE_ID>` | List redacted remote URLs |
| `flint git summary <SESSION> <TURN_ID>` | Inspect worktree commits, diff stats, and fast-forward status |
| `flint git switch <WORKSPACE_ID> <BRANCH> [--create] [--approve \| --deny]` | Switch or create a branch |
| `flint git commit <SESSION> <TURN_ID> --message <MSG> [--approve \| --deny]` | Commit changes in the task worktree |
| `flint git merge <SESSION> <TURN_ID> <TARGET_BRANCH> [--approve \| --deny]` | Merge the task branch into the target branch |
| `flint git discard <SESSION> <TURN_ID> --confirm [--approve \| --deny]` | Discard an unmerged worktree |
| `flint git push <WORKSPACE_ID> <REMOTE> <SRC> <DST> [--approve \| --deny]` | Push a branch to a remote |

> All Git write operations and MCP registrations disclose exact targets and impact on `stderr` and default to deny unless `--approve` is explicitly passed.

### MCP, Templates & Shortcuts

| Command | Description |
| --- | --- |
| `flint mcp list` | List registered MCP servers |
| `flint mcp register <ID> <ABS_PROGRAM> [--workspace ID] [--read-only] [--arg VAL]... [--approve \| --deny]` | Register a local MCP server after review |
| `flint mcp remove <ID> --confirm` | Remove an MCP server registration |
| `flint prompts [--workspace ID]` | List available Slash prompt templates |
| `flint shortcuts` / `set ACTION=CHORD...` / `reset` | Inspect, update, or reset keyboard shortcuts |

---

## Exit Codes

| Code | Meaning |
| --- | --- |
| `0` | Success (synchronous `send` completed, or `--detach` accepted) |
| `1` | Runtime error (daemon unreachable, empty/oversized input, rejected request, busy shutdown) |
| `2` | Invalid arguments or flag combination |
| `3` | Synchronous `send` ended in `Failed`, `Cancelled`, or `BudgetExceeded` |
