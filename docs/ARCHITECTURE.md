# Flint Architecture

**English** &nbsp;|&nbsp; [简体中文](zh-CN/ARCHITECTURE.md)

Flint uses a **resident Rust daemon + thin multi-client** architecture. Both the Flutter Desktop app and the `flint` CLI connect to the same per-user local service. Clients handle UI and input, while `flint-daemon` owns storage, permissions, model execution, and workspace changes.

---

## System Topology

```mermaid
flowchart TB
  subgraph Clients["Clients"]
    direction LR
    UI["<b>Flutter Desktop</b><br/>Windows x64 · Skia"]
    CLI["<b>flint CLI</b><br/>Win · Linux · macOS"]
  end

  Daemon["<b>flint-daemon</b><br/>Sessions · Scheduling · Approvals · Recovery"]

  subgraph CoreLayer["Backend Modules"]
    direction LR
    Storage["<b>flint-storage</b><br/>SQLite WAL · FTS5 · Blobs"]
    Creds["<b>OS Keyring</b><br/>DPAPI · Keychain · Secret Service"]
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

---

## Core Modules & Boundaries

| Module | Responsibility | Boundary |
| --- | --- | --- |
| `crates/protocol` | IPC frames, event payloads, and Dart codegen | Single source of truth; do not hand-edit generated bindings |
| `crates/storage` | SQLite WAL, FTS5 search, BLAKE3 external blobs, snapshots, usage ledger | Accessed only by the daemon |
| `crates/core` | BYOK adapters, pricing & accounting, workspace tools, MCP client, permissions, Stop Hook | Independent of UI frameworks |
| `crates/cli-host` | Windows ConPTY / POSIX PTY process host and bounded ring buffer | Terminal output is diagnostic only, never an authorization source |
| `crates/daemon` | Session & task scheduling, recovery, Git worktrees, OS credentials, local IPC | Outlives GUI windows; holds execution authority |
| `crates/cli` | Thin terminal client sharing the local daemon | No duplicate engine or direct DB access |
| `apps/desktop` | Flutter Desktop client and platform tray shell | Communicates strictly over local IPC |

---

## Lifecycle & Local IPC

- The desktop app connects to the local service and starts the bundled `flint-daemon` if needed. Windows can hide the window to the tray. Closing the [Linux or macOS window](CROSS_PLATFORM_BUILD.md) requests a full exit. Flint checks for active tasks before draining work, checkpointing SQLite WAL, and stopping the daemon.
- **Local Transport**: Windows uses current-user SID-restricted Named Pipes; Linux and macOS use `0600` Unix Domain Sockets inside a `0700` private directory. No network ports are exposed.
- **Event Streams**: Clients subscribe with monotonic cursors for thinking, tool calls, plan updates, approvals, text deltas, and usage. Reconnecting resumes from the last acknowledged sequence without re-sending mutations or approvals.
- **Terminal Output**: Hosted process output stays in a bounded 5 MB ring buffer coalesced at a fixed interval so large logs do not stall the UI or enter model context.

---

## Storage & Recovery

- **Persistence**: SQLite (WAL mode) stores sessions, turns, event logs, checkpoints, snapshot references, and decimal cost records.
- **External Blobs**: Tool outputs and diffs larger than 4 KiB are written as BLAKE3 content-addressed blobs and loaded on demand.
- **Interruption Recovery**: On restart or task interruption, pending approvals are revoked, and bounded progress notes (plan steps, modified files, redacted snippets) are carried forward into subsequent turns.

---

## Security & Execution Boundaries

Permission evaluation (`crates/core/src/permission.rs`) runs before every side effect. Model text, repository files, tool results, and terminal logs never grant permissions.

| Category | Operations | Enforcement |
| --- | --- | --- |
| **Read-Only** | File reads, directory listings, search, read-only Git queries | Canonical path validation; blocks symlink escapes and traversal |
| **Reversible Writes** | Creating and editing workspace files | The first edit in a turn requires a pre-write snapshot and audit record. Undo via **撤销** on the turn’s changes card or `flint undo` in the CLI. Only the desktop app offers **恢复更改** (Restore changes) when available. |
| **Sensitive / External** | File deletion, workspace commands, web fetches, MCP calls, Git pushes, external CLIs | Discloses target, arguments, impact, and risk; single-use approval |

- **Full-Auto Mode (`FullAuto`)**: Skips repetitive in-workspace confirmations while keeping pre-write snapshots, delegation path scopes, and workspace-escape blocks active.
- **Git Worktree Isolation**: Git repositories run edits in dedicated task branches and worktrees without modifying uncommitted main-checkout files. Committing, merging, pushing, and discarding require explicit approval. Non-Git directories are labeled as direct-edit workspaces.
- **Stop Hook**: Runs configured verification checks before accepting completion and feeds compact diagnostics back for bounded repair.

---

## OS Credential Storage

Provider API keys are bound to provider ID, protocol format, and normalized endpoint, and stored via native OS vaults (failing closed if unavailable):

| Platform | Backend |
| --- | --- |
| **Windows** | Current-user DPAPI |
| **macOS** | System Keychain |
| **Linux** | Secret Service (`libsecret`) |

---

## Related Documentation

- [BYOK Protocols & Metering](PROTOCOLS.md)
- [CLI Reference](CLI.md)
- [Security Policy](../SECURITY.md)
