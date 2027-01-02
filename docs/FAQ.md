# Frequently asked questions

[Home](../README.md) · **English** · [简体中文](zh-CN/FAQ.md)

[Startup](#why-cant-the-cli-connect) · [Remote](#why-does-a-reachable-port-fail-to-load-sessions) · [Windows 10](#why-does-private-storage-fail-on-windows-10) · [Data](#where-are-my-data-and-keys) · [Search](#why-cant-i-find-a-session) · [Models](#why-cant-i-fetch-or-use-a-model) · [Context](#why-is-context-missing)

[Approvals](#why-is-a-task-waiting) · [Plugins](#why-did-a-plugin-hook-stay-silent) · [Worktrees](#does-a-successful-preflight-mean-i-can-merge) · [Snapshots](#why-cant-i-restore-a-file) · [Performance](#why-is-a-long-session-slow) · [Diagnostics](#how-do-i-export-diagnostics) · [Updates](#why-is-an-update-blocked)

## Why can't the CLI connect?

1. On Windows, start the desktop app and run `.\bin\flint.exe status` from the app folder. The top-level `flint.exe` opens the GUI. If you added `bin` to `PATH` during setup, open a fresh terminal.
2. For a standalone installation, keep `flint-daemon desktop-serve` running in one terminal and run `flint status` in another under the same OS account. CLI session commands connect to an existing service.
3. Check the executable path and PID in `flint server-info`. Its version and `flint --version` report package versions, which may differ from the release number in **设置 → 应用更新**. If several builds are installed, finish work and fully exit the old one before launching the intended copy.

Run [`flint doctor --json`](CLI.md#service) to separate connection errors from storage problems. If only the daemon check fails, try `flint usage --days 7 --json` to read local totals while the service is stopped. If SQLite cannot open, preserve the complete store before attempting recovery.

## Why does a reachable port fail to load sessions?

For port forwarding, **检测连通性** only opens a TCP connection. Check that the SSH tunnel leads to the intended daemon's IPC endpoint and that **当前连接** shows the right profile. Use `::1` for an IPv6-only forward. Flint maps `localhost` to IPv4. Direct remote hostnames are rejected. Once the tunnel is ready, choose **立即重连** if available. Save drafts before [switching connections](USER_GUIDE.md#remote-connections).

The standalone CLI uses its local daemon. To check a remote task with the CLI, run it on the daemon host under the same user account. Check the session events before resending an interrupted request.

## Why does private storage fail on Windows 10?

On Windows 10 build 19045, opening a drive root could report `STATUS_REPARSE_POINT_ENCOUNTERED` even on an ordinary local NTFS volume. Builds containing the fix in [#13](../CHANGELOG.md#unreleased) retry that step only for a verified local disk mapping.

- Check the Windows build with `winver` and record the Flint version. Confirm that the current user's local application data directory is on a local disk. A substituted directory or network drive does not qualify for this retry.
- If the app cannot start, fully exit it and use a build containing the fix when available. Changing the portable app folder alone leaves the data directory unchanged.
- If the error persists, check available space, folder redirection and whether your local user account owns the data directory. The checks on child directories and permissions still apply. Keep the original store intact and private.

## Where are my data and keys?

| Platform | Default data directory | Provider credential protection |
| --- | --- | --- |
| Windows | `%LOCALAPPDATA%\Flint` | DPAPI encrypts the stored record for the current user |
| macOS | `~/.flint` | Keychain |
| Linux | `~/.flint` | Secret Service through `secret-tool` in the user session |

The store includes `history.sqlite3`, settings, snapshots and external data in `blobs`. Treat the entire directory as sensitive. Both Windows distributions share it. Follow the [backup steps](USER_GUIDE.md#updates-and-backups) before migrating. A copied database alone is incomplete.

## Why can't I find a session?

In the desktop app, connect to the daemon that holds the conversation and press `Ctrl+K` (default). If **正在准备历史索引** appears, keep the search open while Flint retries. If the scope shows **当前工作区**, click it to switch to **全部工作区**. Clear **仅收藏**, select **全部标签** if shown and try a short phrase from a message. Archived sessions can appear in the results.

FTS5 searches titles, conversation text and summaries. It treats input as a phrase, so typing a query operator will not combine alternatives. Use the [tag filter](USER_GUIDE.md#session-search-and-tags) to match a tag. Sensitive fields can be omitted from search. For a project path, use `@` in the composer.

## Why can't I fetch or use a model?

Check the [protocol and base URL](PROTOCOLS.md#supported-protocols). Use HTTPS or loopback HTTP and keep credentials out of the URL. After changing the protocol or destination, enter the key again. Check that the OS credential service is available to the account running the daemon.

If the gateway lacks a model catalog, add the exact model ID manually, enable it and select an executor. The CLI has no provider setup command. `flint status` reads the session and workspace counts from the daemon without testing the provider.

## Why is context missing?

- **File references.** An `@` selection supplies a path. Check that the session has the right workspace, the file is visible under its ignore rules and the task checkout contains it. Ask the model to read the file if needed.
- **Images.** Direct CLI sessions and CLI planners accept text only. Remove the image or select an API model that supports images.
- **Local skills.** Open `/skills`, refresh and check the source. A same-name workspace skill takes priority. Start the draft with `/skill:name` and add the task after it. Text in a prior reply cannot invoke a skill. See [commands and references](USER_GUIDE.md#slash-commands-and-references).
- **Goals and memory.** A goal belongs to one conversation. To use project memory, select an API model or orchestration, check the workspace and confirm **启用** on the note. Context limits can exclude notes even when enabled. Pin the most useful ones. See [goals and project memory](USER_GUIDE.md#session-goals-and-project-memory).

## Why is a task waiting?

Open the same session's **审批** tab and review the target and effect. Approve only the expected request or deny it. A different session's mode cannot resolve this request. After reconnecting, run `flint events SESSION` on the daemon host before submitting again. Interrupted approvals may no longer be valid. See [approval rules](SECURITY.md#approvals).

With [cross-engine routing](ARCHITECTURE.md#cross-engine-routing), a local CLI can require another launch for execution or review. Each launch needs its own approval, even in **自主执行** (full auto). Verify the executable and role before deciding. If the planner never delegates, check the executor selection, workspace and read-only mode.

## Why did a plugin hook stay silent?

Check that the desktop session has a workspace and uses an API model or orchestration. Run `flint plugins list --json` at the project root on the daemon host. A disabled or invalid workspace bundle can shadow a global one. Review diagnostics, the event and any tool matcher. Enabling the plugin alone cannot authorize its commands.

Check the [workspace and file grants](HOOKS.md#authorize-a-workspace-or-plugin) against the current configuration. A changed file needs fresh review. Start a new turn after making changes. `SessionStart` applies only to the first turn of the chat.

## Does a successful preflight mean I can merge?

No. A completed [read-only preflight](USER_GUIDE.md#check-a-worktree-before-merging) can exit with code `0` even with conflicts. Read `merge_check` and the reported paths. `Unavailable` gives no forecast. `Clean` applies to the reported target commit and excludes uncommitted changes in the primary checkout. Recheck after either side changes. For a desktop merge, commit the reviewed changes and make sure both worktrees are clean. The primary worktree must have the target branch checked out at the task's base commit. The fast-forward merge requires separate approval.

## Why can't I restore a file?

Finish workspace tasks and resolve pending approvals. Open **快照**, refresh and preview the file. Restore is disabled if the current file already matches. If the task checkout, branch or base changed, verify the original worktree. Flint will not redirect the restore to the primary checkout. If the task branch has advanced beyond its base commit, Flint blocks the restore. Review and undo committed changes in Git.

If confirmation was lost, check the file and the safety backup before retrying. For a confirmed restore, use **撤销本次恢复** to return to the previous state. See [file and turn recovery](USER_GUIDE.md#review-a-turn).

## Why is a long session slow?

- If the response is still streaming, check the context meter and pending tools. Trim eligible results or start a smaller session. Supply only the relevant files and images.
- If scrolling pauses, use the down arrow to resume following. Load older changes as needed. The terminal retains a bounded tail, so missing early lines can indicate truncation.
- The [performance checks](../benches/perf-gate.md) measure synthetic database and terminal workloads. The thresholds apply only to those tests and exclude desktop frame rate and provider response time.

## How do I export diagnostics?

Run these commands in a private folder on the daemon host. Substitute the actual session and turn IDs. Wait for the turn to finish before exporting the transcript. Capture terminal output while it is still available.

```sh
flint sessions
flint history chat-1
flint events chat-1 > events.json
flint terminal chat-1 TURN_ID > terminal.txt
flint sessions export chat-1 --format md --output conversation.md
```

`events` returns one page. Use `--after N` with the last consumed sequence for the next page. `terminal` captures available output and reports truncation on standard error. The CLI filters sensitive content during transcript export, but private details can remain. Review **all** files manually and remove private paths, source, prompts and credentials. Share only the smallest relevant excerpt with the OS build, app version and steps. For vulnerabilities, [report privately](../SECURITY.md).

If export fails, verify the session ID, wait for pending work and check the daemon connection. Retry with a new filename in an existing writable folder. For a readable copy without a terminal, use [desktop export](USER_GUIDE.md#export-a-session).

## Why is an update blocked?

To check for Windows updates, save your drafts before switching to **本机内置服务**. Finish active tasks, context compaction and pending Git or MCP approvals. If the download or checksum fails, check free space, access to the release service and write access to the app folder. Retry in **设置 → 应用更新**. Keep the current installation if verification fails.

If GitHub rate-limits the release API, stable builds check the latest stable release and prerelease builds use the repository’s Atom feed. Update notes may be missing on this fallback path. No GitHub sign-in is required.
