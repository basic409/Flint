# Flint architecture

[Home](../README.md) · **English** · [简体中文](zh-CN/ARCHITECTURE.md)

[Topology](#topology) · [Modules](#modules) · [Request lifecycle](#request-lifecycle) · [Recovery](#storage-and-recovery) · [Verification](#verification)

The Flutter desktop and `flint` CLI share a per-user Rust daemon. The clients present history and collect input. The daemon schedules work and enforces permissions.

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
    Core["<b>flint-core</b><br/>BYOK · Tools · MCP · Permissions"]
    Host["<b>flint-cli-host</b><br/>ConPTY · POSIX PTY"]
  end

  Repo["<b>Workspace / Git Worktree</b><br/>Snapshots · Diffs · Undo"]

  UI <-->|"Local IPC"| Daemon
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

## Request lifecycle

1. Start the desktop app or run `flint-daemon desktop-serve`. The app connects to the local service and starts the bundled daemon if needed. Windows restricts the named pipe to the user's SID. On Linux and macOS, the desktop app and CLI share the Unix domain socket `~/.flint/history.sock` (mode `0600`) in a private directory (mode `0700`). These client connections use no TCP listener.
2. The [dispatcher](../crates/daemon/src/desktop.rs) checks the session, selected engine and saved policy. It accepts one active generation per session and up to four concurrent generations across sessions. A chat without a workspace is read-only.
3. The daemon resolves the enabled model and credential, assembles context and calls the [configured provider](PROTOCOLS.md). For orchestration, the planner delegates explicit file scopes. The executor works within the turn policy and the delegated scope.
4. [Permission checks](../crates/core/src/permission.rs) evaluate the operation and resolved targets. Flint’s built-in editing tools use a separate worktree in a Git repository. Invalid repository boundaries, including subfolders of a repository, block direct editing. A standalone non-Git folder is edited in place. See [approval and undo limits](SECURITY.md).
5. Clients follow sequenced events for output, tools, plans, approvals and usage. They can resume reads from a cursor after disconnecting. Inspect the event stream before resubmitting an unconfirmed mutation. Hosted terminal capture retains the last 5,000,000 bytes and reports gaps to readers.

## Storage and recovery

SQLite in WAL mode holds session history, events, checkpoints, snapshot references and cost records. Large tool results and diffs can live in BLAKE3-addressed blobs. Recent-history queries can read summaries without loading each blob.

On Windows, closing the window with minimize-to-tray enabled leaves the service running. On Linux and macOS, closing the main window requests a full exit. Closing a history-only window leaves the service running. Flint checks for active tasks and asks for confirmation before stopping them. The daemon drains work and checkpoints the SQLite WAL before shutdown.

On restart, interrupted work and pending approvals need review. Check [history](CLI.md#sending-streaming-and-metering) and [changes](CLI.md#approvals-diffs-and-rollback) before continuing. Keep the database and blobs together when [backing up](USER_GUIDE.md#updates-and-backups).

## Verification

From the repository root, run the applicable [contributor checks](../CONTRIBUTING.md#verification-commands). After wire changes, regenerate the desktop bindings and review the diff. For storage or process-host changes, run the [performance gate](../benches/perf-gate.md) and record both correctness and timing results.
