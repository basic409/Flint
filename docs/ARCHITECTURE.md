# Flint architecture

[Home](../README.md) · **English** · [简体中文](zh-CN/ARCHITECTURE.md)

[Topology](#topology) · [Modules](#modules) · [Routing](#cross-engine-routing) · [Request lifecycle](#request-lifecycle) · [Hooks](#hooks-and-plugins) · [Recovery](#storage-and-recovery) · [Verification](#verification)

By default, the Flutter desktop and `flint` CLI share a per-user Rust daemon. The clients present history and collect input. The daemon schedules work and enforces permissions.

## Topology

```mermaid
flowchart TB
  subgraph Clients["Clients"]
    direction LR
    UI["<b>Flutter Desktop</b><br/>Windows x64<br/>Linux · macOS (development)"]
    CLI["<b>flint CLI</b><br/>Win · Linux · macOS"]
  end

  Daemon["<b>flint-daemon</b><br/>Sessions · Scheduling · Approvals · Recovery"]

  subgraph CoreLayer["Backend Modules"]
    direction LR
    Storage["<b>flint-storage</b><br/>SQLite WAL · FTS5 · Blobs"]
    Creds["<b>OS credential protection</b><br/>DPAPI · Keychain · Secret Service"]
    Core["<b>flint-core</b><br/>Provider APIs · Tools · MCP · Permissions"]
    Host["<b>flint-cli-host</b><br/>ConPTY · POSIX PTY"]
  end

  Repo["<b>Workspace / Git Worktree</b><br/>Snapshots · Diffs · Undo"]

  UI <-->|"Local IPC or forwarded loopback TCP"| Daemon
  CLI <-->|"Local IPC"| Daemon
  Daemon <--> Storage
  Daemon <--> Creds
  Daemon --> Core
  Daemon --> Host
  Core --> Repo

  classDef surface fill:#F4F4F5,stroke:#D4D4D8,stroke-width:1px,color:#18181B,rx:8,ry:8;
  classDef primary fill:#18181B,stroke:#3F3F46,stroke-width:1.2px,color:#FAFAFA,rx:8,ry:8;
  class UI,CLI,Storage,Creds,Core,Host,Repo surface;
  class Daemon primary;
  style Clients fill:transparent,stroke:#A1A1AA,stroke-width:1px,stroke-dasharray:4 4;
  style CoreLayer fill:transparent,stroke:#A1A1AA,stroke-width:1px,stroke-dasharray:4 4;
```

The desktop can start the bundled daemon. CLI session commands require a running daemon. Windows restricts the named pipe to the user's SID. Linux and macOS use the Unix domain socket `~/.flint/history.sock` (mode `0600`) in a private directory (mode `0700`). Running `flint-daemon desktop-serve` starts this local service without a TCP listener.

The [desktop transport](../apps/desktop/lib/ipc/daemon_transport.dart) can instead connect to a [forwarded daemon](USER_GUIDE.md#remote-connections) through a loopback TCP port. The operator sets up the tunnel. Each workbench connects to one daemon at a time. On reconnect, the client retries the read-only session listing. It leaves unconfirmed writes for the user to check.

## Modules

| Source | Responsibility |
| --- | --- |
| [Protocol](../crates/protocol) | IPC messages, events and the Dart binding generator |
| [Storage](../crates/storage) | SQLite history, FTS5 search, blobs, snapshots and usage records |
| [Core](../crates/core) | Provider protocols, accounting, workspace tools, MCP client, permission rules and completion checks |
| [CLI host](../crates/cli-host) | ConPTY and POSIX PTY process handling with bounded output |
| [Daemon](../crates/daemon) | Sessions, scheduling, approvals, worktrees, credential access, local IPC and Windows updates |
| [CLI](../crates/cli) | Command parsing, service requests, streams and exports |
| [Desktop](../apps/desktop) | Flutter UI, local client, Windows shell integration and [Linux GTK and macOS AppKit runners](CROSS_PLATFORM_BUILD.md) |

## Cross-engine routing

The daemon can run one engine directly or route planning and execution independently. The [routing tests](../crates/daemon/tests/byok/desktop/matrix.rs) exercise all four combinations.

| Planner | Executor | Where the work runs |
| --- | --- | --- |
| API | API | The daemon calls the configured provider for each role. |
| API | CLI | The API planner delegates a scoped task to an approved local process. |
| CLI | API | The local planner proposes a delegation. The daemon calls the executor model and returns its report to the planner. |
| CLI | CLI | The daemon starts a separate approved process for each local role step, including review. |

Delegation requires a workspace and a mode that allows it. The planner can inspect the project and review results. The daemon limits the executor's built-in edits to the delegated paths and the turn's permission policy.

Selecting a local CLI directly puts Flint in read-only Q&A mode. In orchestration, the [CLI adapter](../crates/daemon/src/byok/host/cli/routed.rs) accepts tool proposals only from a complete final reply and only for tools offered to that role. CLI events cannot authorize operations. The program itself runs with the daemon user's OS permissions.

The [summarizer](../crates/daemon/src/byok/host/summary.rs) has a separate route. With automatic compaction enabled, Flint can ask to launch a CLI explicitly selected for in-turn summaries. If approval is denied or the CLI fails, Flint retains the original text and prior progress. Standalone compaction requires an API route.

## Request lifecycle

1. The desktop [composer](../apps/desktop/lib/ui/composer_menu.dart) brings together slash commands, templates and local skills. An `@` selection adds a relative file or directory path to the prompt. Flint checks permissions when a built-in tool reads the target.
2. The [dispatcher](../crates/daemon/src/desktop.rs) checks the session, selected engine and saved policy. Generation and manual context compaction share a limit of one operation per session and four across the daemon. A chat without a workspace is read-only.
3. For a model turn, the daemon assembles context for the selected [API provider](PROTOCOLS.md) or CLI role. The current session goal and checklist take precedence over older summaries. In workspace turns using an API model or orchestration, Flint includes enabled [project memory](../crates/core/src/memory.rs) as space permits. The [workbench](../crates/daemon/src/desktop/workbench.rs) resolves a leading `/skill:` invocation from the current prompt for this turn only. None of these inputs grants permissions.
4. [Permission checks](../crates/core/src/permission.rs) evaluate the effective operation and resolved targets. Built-in edits use a separate task worktree in Git repositories. Invalid boundaries, including repository subfolders, block direct edits. A standalone non-Git folder is edited in place. Flint records the previous file state before a built-in edit. See [approval and undo limits](SECURITY.md).
5. Clients follow sequenced events for output, tools, plans, approvals and usage. They can resume reads from a cursor after disconnecting. Inspect the event stream before resubmitting an unconfirmed mutation. Hosted terminal capture retains the last 5,000,000 bytes and reports gaps to readers.

The [read-only merge preflight](../crates/daemon/src/worktree/preview.rs) uses disposable Git state to compare the task checkout, including pending edits, with the committed local target. It excludes uncommitted changes in the primary checkout. A clean result grants no merge approval.

## Hooks and plugins

For desktop workspace turns using an API model or orchestration, the daemon selects [lifecycle hooks](HOOKS.md) at the start of the turn. `SessionStart` applies only to the first turn of the chat. `PreInvocation` and `PostInvocation` run before and after a model step. `PreToolUse` can request review or change arguments before native checks. `PostToolUse` can filter the result. `Stop` runs before host verification of a proposed answer.

[Plugin bundles](HOOKS.md#package-a-plugin) can supply rules, skill documents and hooks. A workspace bundle shadows the entire global bundle with the same directory ID. The user's enablement choice follows that ID across workspaces. Hook commands require [separate trust](HOOKS.md#authorize-a-workspace-or-plugin). A bundled MCP configuration only signals its presence.

## Storage and recovery

SQLite in WAL mode holds session history, events, checkpoints, snapshot references and cost records. Large tool results and diffs can live in BLAKE3-addressed blobs. Recent-history queries can read summaries without loading each blob.

The [FTS5 index](../crates/storage/src/history/search.rs) covers desktop session titles, user messages, assistant replies and summaries. SQLite triggers maintain the index. Search treats input as a literal phrase and joins matches to the session catalog for workspace, tag and pinned filters.

For [single-file recovery](../crates/daemon/src/desktop/snapshots.rs), the daemon reopens the recorded checkout for preview and restore. A missing task worktree blocks recovery there. Once the task branch has advanced beyond its base commit, use Git to undo those changes. Restoring a version first saves the current state, including file absence, so the restore itself can be undone.

On Windows, closing to the system tray leaves the daemon running. On Linux and macOS, closing the main window requests a full exit. With the built-in local connection, Flint asks before stopping active tasks. The daemon drains work and checkpoints the SQLite WAL during shutdown. Closing a history-only window leaves the daemon running. Exiting the desktop app while connected through a tunnel leaves the remote daemon running.

On restart, interrupted work and pending approvals need review. Check [history](CLI.md#sending-streaming-and-metering) and [changes](CLI.md#approvals-diffs-and-rollback) before continuing. Keep the database and blobs together when [backing up](USER_GUIDE.md#updates-and-backups).

## Verification

From the repository root, run the applicable [contributor checks](../CONTRIBUTING.md#verification-commands). After wire changes, regenerate the desktop bindings and review the diff.

The [performance checks](../benches/perf-gate.md) checks correctness and timing on synthetic workloads. HeavyDB sets a default P99 limit of 8,333 µs each for `recent_50` and `session_page`. Cold reopen and budget aggregation each have a 50 ms P99 limit. The PTY check requires capture of at least 10,000 lines per second by default. These are test thresholds. The checks exclude desktop rendering and provider latency.
