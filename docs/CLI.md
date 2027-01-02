# Flint CLI reference

[Home](../README.md) · **English** · [简体中文](zh-CN/CLI.md)

[Quick start](#quick-start) · [Service](#service) · [Storage](#storage-maintenance) · [Workspaces](#workspaces-and-sessions) · [Worktrees and memory](#worktrees-and-project-memory) · [Plugins](#plugins) · [Sending](#sending-streaming-and-metering) · [Usage](#usage-reports) · [Approvals](#approvals-diffs-and-rollback) · [Git](#git-worktree-delivery) · [Settings](#mcp-templates-and-shortcuts) · [Exit codes](#exit-codes)

`flint` connects to the local `flint-daemon` and shares sessions, workspaces, approvals, usage totals and running tasks with the desktop app. Use `--json` for diagnostics and aggregate usage reports in scripts.

## Quick start

1. Launch the desktop app or run `flint-daemon desktop-serve` in a separate terminal. On Windows the CLI is `bin\flint.exe` under the application folder. Put `bin` on `PATH` to use the examples.
2. Run `flint status`, then `flint workspaces`. To register the current project root in PowerShell, use `flint add-workspace (Get-Location).Path`. In a POSIX shell, use `flint add-workspace "$PWD"`.
3. Run `flint new 1` with the returned workspace ID. For chat only, run `flint new`. Replace `chat-1` below with the new session ID. A [configured provider and executor](USER_GUIDE.md#models-and-context) are required to send a model request. The CLI has no provider setup command.

```sh
flint doctor --json
echo "Explain the project layout" | flint send chat-1 --mode ask --text
flint history chat-1
flint usage chat-1
flint sessions export chat-1 --format txt
flint usage --days 7 --json
```

`send` reads one interactive line or up to 65,536 bytes of piped UTF-8. For lists with `next_before`, pass its value to `--before`. Use `flint --help` (or `flint -h`) for the installed syntax and `flint --version` for the CLI package version.

## Command reference

### Service

| Command | Description |
| --- | --- |
| `flint doctor [--json] [--strict]` | Check local storage, SQLite, daemon connectivity, local keyring components, the Git executable path, provider/model/MCP counts, plugin packages and local CLI engine paths. |
| `flint completions bash\|zsh\|fish\|powershell` | Write a completion script for the selected shell to stdout. No daemon is required. |
| `flint status` | Check daemon connectivity, CLI package version, unarchived session count and workspace count |
| `flint server-info` | Print the running daemon’s package version, executable path and PID |
| `flint daemon-stop [--force]` | Stop the daemon. Active tasks block shutdown unless `--force` cancels them. |

`doctor` and aggregate usage reports read local history without starting the daemon or migrating the database. If the daemon is stopped, the connectivity check fails, but you can still get aggregate usage reports.

`doctor --json` writes one JSON object to stdout even when a check fails. Each check reports `ok`, `warn` or `error`. A headless session may leave keyring availability unconfirmed (`warn`). The checks inspect local files and use a read-only daemon version query. They never launch Git, keyring utilities, plugin scripts or CLI engines, contact a model provider, or read stored credentials. A successful check confirms the Git path or local keyring prerequisites. It does not verify the Git version or unlock the keyring. Warnings alone return 0 by default and 1 with `--strict`. Errors return 1, with exit code 3 taking precedence when the daemon is unreachable. The top-level `ok` is true exactly when the exit code is 0. The `strict` field records which policy was used.

Two read-only checks also provide top-level JSON summaries. An unavailable summary is `null` and the corresponding check reports `warn`.

- `plugins` uses the same current-directory and global inventory as `flint plugins list`, including disabled packages. It reports package `count`, total `diagnostics` and the number of missing or malformed manifests in `invalid_manifests`. The `paths` array groups those failures by masked path pattern and count. Any diagnostic or a fallback to global plugins alone (`global_only: true`) triggers a warning.
- When the running daemon version matches the CLI, `cli_engines` reads all configured profiles, including disabled ones, from the local history database in read-only mode. It reports `count`, `available` and `unavailable` without printing names, paths or arguments. Missing or unusable executable paths trigger a warning. The check inspects local files without launching engines, contacting providers or testing login status.

### Storage maintenance

These commands operate on the existing local history store without a daemon connection. Add `--json` for one JSON report on stdout.

| Command | Effect |
| --- | --- |
| `flint storage check [--json]` | Run SQLite `quick_check` and `foreign_key_check` read-only. Report database and WAL sizes in bytes, session and event counts, distinct referenced Blobs and orphan Blobs. |
| `flint storage gc [--apply] [--grace-minutes N] [--json]` | Preview eligible orphans and their total size. Only `--apply` deletes files and checkpoints the WAL. |

`check` reports `database_bytes`, `wal_bytes`, `session_count`, `event_count`, `referenced_blobs` and `orphan_blobs`. It counts orphans of all ages, skips pending publications and does not rehash Blob contents. A failed check returns 1 with a diagnostic on stderr. A nonzero orphan count alone is normal.

`gc` protects files modified within the last 10 minutes by default. Set `--grace-minutes` to a whole number of at least 1. The read-only preview leaves the WAL untouched and reports `dry_run: true`, `grace_minutes`, `eligible_files` and `eligible_bytes`. Review the preview before applying the same 30-minute grace period.

```sh
flint storage gc --grace-minutes 30 --json
flint storage gc --grace-minutes 30 --apply --json
```

**`--apply` deletes eligible files without a prompt.** Close the desktop app and stop the daemon first. If Flint cannot acquire the write or Blob publication lock, it exits with code 1 before deleting any files. Flint skips referenced Blobs and files marked as pending, and reports `removed_files` and `bytes_freed` using deleted file lengths. If `wal_checkpoint` is `failed`, the command returns 1 and the reported deletions still stand.

### Workspaces and sessions

| Command | Description |
| --- | --- |
| `flint workspaces` | List registered workspaces |
| `flint add-workspace <ABS_PATH>` | Register a local project directory (absolute path required) |
| `flint remove-workspace <WORKSPACE_ID> --confirm` | Unbind a workspace (preserves source files on disk) |
| `flint sessions [--archived] [--before N]` | List active or archived sessions with pagination |
| `flint sessions list [--tag TAG] [--workspace ID] [--limit N] [--archived] [--json]` | List the 20 most recently updated active sessions and their tags by default. JSON includes `sessions[].tags` and the filtered `total` before the limit. |
| `flint sessions search QUERY [--tag TAG] [--workspace ID\|PATH] [--archived] [--limit N] [--json]` | Search titles and messages with FTS5. Each row shows the session ID, workspace ID, UTC update time, tags, title and matching excerpt. |
| `flint sessions tag ID [--add TAG...] [--remove TAG...] [--clear] [--json]` | Read or edit the tags of an active or archived session by full ID. Use `--clear` alone to remove all tags. |
| `flint sessions show ID [--json]` | Show the most recent 20 turns and changed files. An exact ID wins. A prefix must be unique across active and archived sessions. Ambiguous prefixes list candidate IDs on stderr and return 2. |
| `flint sessions fork ID [--turn N] [--title TITLE] [--json]` | Fork through a completed turn using the full session ID. The default is the latest completed turn. |
| `flint new [WORKSPACE_ID]` | Create a session (omit workspace for a chat-only session) |
| `flint rename <SESSION> <TITLE>` | Rename a session |
| `flint archive <SESSION> [--undo]` | Archive or restore a session |
| `flint pin <SESSION> [--undo]` | Pin or unpin a session |
| `flint delete <SESSION> --confirm` | Permanently delete local session history (preserves disk files) |
| `flint search <QUERY> [--workspace ID] [--limit N] [--text]` | FTS5 full-text search across session titles and messages |
| `flint sessions export <SESSION> [--format md\|txt\|json] [--output FILE] [--force] [--include-tools] [--include-thinking]` | Export a redacted transcript in chronological order. By default, the CLI writes Markdown to standard output and omits tool summaries and recorded thinking. |
| `flint export <SESSION> [--format markdown\|json] [--output FILE]` | Export a redacted transcript after the task finishes (default format is Markdown) |

Use a matching local daemon for session commands. The daemon checks titles, messages, changed paths and tags for configured keys. If it cannot verify the keys, it hides affected fields in list and detail views. The CLI masks recognizable credentials and private paths and removes highlighting controls from search excerpts. Review the output before sharing.

Run `flint sessions fork chat-1 --turn 3 --title "Alternative" --json` to create an independent session through turn 3. The daemon selects the boundary atomically. Turn numbers start at 1. With no `--turn`, a streaming reply is skipped and the latest completed turn is used. If no turn has completed or the requested turn is unfinished or beyond the history, the command exits 1 without creating a session. An invalid number such as `0` exits 2.

The table and JSON report `session_id`, `parent_session_id`, `forked_from_turn` and the sanitized `title`. The title defaults to the parent’s. An explicit title must be nonempty, with no control characters and at most 128 UTF-8 bytes. The fork inherits no running task, approval or checkout.

#### Search and tag sessions

```sh
flint sessions tag chat-1 --add release "needs review" --remove draft
flint sessions list --tag release --json
flint sessions search "build failure" --workspace . --tag release --limit 5
flint sessions search "构建失败" --archived --json
flint sessions tag chat-1 --json
flint sessions tag chat-1 --clear
```

Both `list` and `search` default to active sessions. Use `--archived` for archived sessions only. Both accept a numeric workspace ID. Search also accepts a relative or absolute path to a registered root. A subdirectory must itself be a registered root. Omitting `--workspace` searches across workspaces. A missing session, workspace or path returns 4.

Quote multiword queries in your shell. FTS5 searches a literal phrase with a prefix match on its last term. Quotes and operators in the input cannot change the search syntax. Include a letter or digit and use at most 256 UTF-8 bytes. The search limit is 1–100 hits (default 20). A title and multiple turns can match in one session.

The table shortens long excerpts around the first match. Use `--json` for more context. Both formats remove highlighting controls and collapse whitespace in excerpts. The character offset refers to the original title or message.

With `--json`, search returns `ok`, `results` and `truncated`. Each result has `session_id`, `workspace_id` (nullable), `title`, `tags`, `snippet`, `turn_no` (0 for a title), `match_offset` (characters), `updated_at_ms` (latest event in Unix milliseconds, or null), `pinned` and `archived`. No matches return an empty array and exit code 0. The daemon returns up to 100 hits across both archive states. The CLI filters by state before applying the limit. If the window fills or the limit omits hits, `truncated` is true. Narrow the query, workspace or tag to see more relevant hits.

Without edit flags, `tag` displays the current tags. Repeat `--add` or `--remove`, or give either flag several values. Tags ignore case and collapse whitespace. Keep up to 8 distinct tags of at most 24 characters each. Empty, sensitive or invisible values, conflicting edits and invalid queries return 2.

Adding an existing tag or removing an absent one succeeds with exit code 0. If nothing changed, the CLI skips the write and reports this in text mode. An explicit `--clear` also removes hidden tags. The CLI writes the full replacement in one request, so avoid simultaneous edits to the same session. Tag JSON contains `ok`, `session_id` and the resulting `tags` array.

Both export commands require a running local daemon and an idle session. Neither contacts a model provider. The daemon checks the text against configured keys. The CLI masks fields containing recognized credentials or private paths. Review the text before sharing, especially if you include tool summaries or recorded thinking.

With `sessions export`, use `--output FILE` to save the transcript. The CLI writes a temporary file in the destination directory so the final path shows only the complete file. Replacing an existing regular file requires `--force`. Use a local path. Windows UNC paths are rejected. The older `export` command overwrites existing files and includes tool summaries by default.

For example, run `flint sessions export chat-1 --format json --output conversation.json` in a writable private folder. If the destination exists, choose a new name. Even with `--force`, a directory or symbolic link is rejected. The [desktop dialog](USER_GUIDE.md#export-a-session) offers Markdown and plain text.

### Worktrees and project memory

These commands print a table by default, except `memory remove`, which prints a confirmation. Add `--json` for one JSON object on stdout on success. For all `memory` commands, `worktrees list`, `worktrees create` and `worktrees prune`, `--workspace` accepts a numeric ID from `flint workspaces` or a relative or absolute path to the registered root. Use `--workspace .` at the project root. Only omitting the flag searches upwards for the nearest registered workspace. A missing or unmatched path returns 4.

| Command | Result |
| --- | --- |
| `flint worktrees list [--workspace ID\|PATH] [--json]` | Each managed checkout in `worktrees[]` has `worktree_id`, `branch`, `active` and `merge_check` against the local default branch. The `stats` object contains `head`, `dirty_files`, `insertions`, `deletions`, `ahead` and `behind`. If counts are unavailable, `stats` is `null`. |
| `flint worktrees create [--workspace ID\|PATH] [--base BRANCH] [--title TITLE] [--json]` | Create a session with an isolated checkout. Choose a local branch with `--base` or omit it to use the local default branch. Returns `session_id`, `workspace_id`, short branch name `branch` and `base_commit`. |
| `flint worktrees preflight <WORKTREE_ID> [--json]` | Read-only merge forecast with `target_branch`, `target_head`, `merge_check` and exact relative paths in `conflicts`. |
| `flint worktrees merge <WORKTREE_ID> [--workspace ID\|PATH] [--strategy merge\|squash] [--apply] [--json]` | Preview a merge into the local default branch. Only `--apply` approves a merge. The default strategy is `merge`. |
| `flint worktrees prune [--workspace ID\|PATH] [--apply] [--json]` | Preview all `candidates` and their protection status. Only `--apply` requests removal. The `pruned` array lists confirmed removals by branch. |
| `flint memory list [--workspace ID\|PATH] [--json]` | Include disabled notes. Each `memories[]` entry contains only `id`, redacted `title`, `pinned` and `enabled`. The table clips titles after 48 Unicode characters. JSON keeps the complete sanitized title. Note bodies are always omitted. An empty list returns 0 with just the table header or an empty array in `memories`. |
| `flint memory add <TITLE> --content <TEXT> [--pinned] [--disabled] [--workspace ID\|PATH] [--json]` | Create an enabled, unpinned note by default. JSON contains `workspace_id` and a single `memory` with the same fields as a list entry. |
| `flint memory pin\|unpin <ID> [--workspace ID\|PATH] [--json]` | Change only the pinned state. Returns the same summary as `add`. |
| `flint memory enable\|disable <ID> [--workspace ID\|PATH] [--json]` | Include or exclude the note from project context without deleting it. Returns the same summary as `add`. |
| `flint memory remove <ID> [--workspace ID\|PATH] [--json]` | **Delete immediately without a prompt.** JSON contains `workspace_id` and `removed_id`. |

For example, run `flint memory add "Tests" --content "Run cargo test before merging" --pinned --json` and use the returned `memory.id` for later changes. Titles and bodies must contain non-whitespace text and are limited to 96 and 2048 Unicode characters respectively, including whitespace. Neither argument may start with `--`. Each workspace holds up to 32 notes. Keep secrets out of `--content` because shell history and process listings can record arguments.

Memory commands omit bodies from results and errors. Note IDs are decimal integers from 1 to 4294967295 without a sign or leading zeros. Invalid arguments return 2. A missing note or workspace returns 4, including when a note is deleted during a flag update. A rejected save (for example, sensitive text or a full workspace) returns 1. If the daemon masks the note, Flint refuses to overwrite it to change a flag. Errors go to stderr and leave stdout empty.

Copy a `worktree_id` from the list, for example `flint worktrees preflight 1:chat-2:edit --json`. It identifies the workspace, session and turn, so the command works from any directory. A checkout awaiting its first turn, a deleted chat or a masked turn ID yields `null` in the list. Both commands show up to 48 characters of the target branch in the table. Their JSON includes the full sanitized `target_branch` and full `target_head` commit ID.

The forecast includes staged, unstaged and non-ignored untracked files in the task checkout and compares them with the committed local target. It excludes edits in the primary checkout. Line counts (`+N -M`) start at the merge base. Ahead and behind count only commits. A completed forecast exits 0 even with conflicts. Scripts should check `merge_check` for `Clean`, `Conflicts` or `Unavailable`. A clean forecast does not authorize a merge.

Start with `flint worktrees create --workspace . --base topic --title "Fix tests"`. Use the returned `session_id` immediately with `flint send`. The daemon provisions the checkout first. If the subsequent rename or branch lookup fails, use the reported session ID to inspect the result before retrying. After the task finishes, copy the `worktree_id` from `flint worktrees list`. An explicit `--workspace` on `merge` must match the embedded workspace. The starting branch does not change the merge target.

```sh
flint worktrees merge 1:chat-2:edit --json
flint git commit chat-2 edit --message "Fix tests" --approve
flint worktrees merge 1:chat-2:edit --strategy squash --json
flint worktrees merge 1:chat-2:edit --strategy squash --apply --json
```

Without `--apply`, `merge` only runs the read-only forecast and creates no approval. JSON adds `dry_run`, `strategy`, `file_count`, `stats` and `head` to the preflight fields. The source commit is `stats.head`. The new target commit is `head`, which is `null` during preview. Commit pending task edits first and keep the primary checkout clean.

**`--apply` grants one approval without another prompt.** Flint runs a fresh forecast, pins both heads, discloses the proposal on stderr and resolves it once on the same connection. If the target branch or a path would be masked or shortened in the proposal, Flint stops before requesting approval. The daemon checks and locks both refs before updating the target. The `merge` strategy creates a two-parent commit. The `squash` strategy creates one single-parent commit. Both retain the task branch and checkout.

With `--apply`, conflicts, a dirty task or primary checkout, a refusal or stale refs return 1. A lost connection returns 3. On these failures stdout stays empty, even with `--json`. If the result is unconfirmed, check the target branch before retrying.

Run `flint worktrees prune --workspace 1` for a read-only preview (`dry_run: true`). **`--apply` authorizes removal without a prompt, including in scripts.** Flint repeats the preview, discloses each `Eligible` checkout on stderr and approves it individually on the same daemon connection. The daemon rechecks eligibility and keeps branches and commits. Flint skips `Active`, `Dirty`, `Incomplete`, `Locked` and `Unverified` checkouts.

A rejected or unconfirmed approval stops the batch. Rejection returns 1 and a lost connection returns 3. Flint reports the number of confirmed removals on stderr and emits no partial JSON on stdout. Earlier removals stand. Inspect a new preview before retrying.

### Plugins

Run `flint plugins --help` for a quick reference. Run these commands from the project root or pass an existing local directory with `--workspace PATH`. The default is the current directory. Plugin commands work without a running daemon or a registered workspace.

```sh
flint plugins init style
flint plugins list
flint plugins list --json
flint plugins disable style
flint plugins enable style
flint plugins reset style
```

| Command | Description |
| --- | --- |
| `flint plugins list [--workspace PATH] [--json]` | Inspect workspace and global plugins, including disabled bundles and diagnostics for rejected files. |
| `flint plugins enable ID [--workspace PATH] [--json]` | Enable this plugin by directory ID. |
| `flint plugins disable ID [--workspace PATH] [--json]` | Disable this plugin and keep its files. |
| `flint plugins reset ID [--workspace PATH] [--json]` | Remove the override and use the manifest default, including `"disabled": true`. |
| `flint plugins init NAME [--scope workspace\|global] [--workspace PATH] [--force]` | Create a workspace plugin by default. Use `--scope global` to install in the private Flint store. |

The directory name is the ID. A workspace copy shadows the entire global copy, even when disabled or broken. The table shows the effective state and its source (`default` or `override`). `list --json` returns `plugins` and `diagnostics` in one object. Each row includes `id`, `scope`, `enabled`, `enabled_override` (`null` for the default) and `shadows_global`. The `skills` and `rules` counts cover Markdown files. The `hooks` and `mcp` counts indicate configuration file presence (0 or 1). Check diagnostic paths and reasons for rejected copies.

Switches apply to that ID **across workspaces** through the private `config.json`. The workspace selects the copy to inspect. A successful change prints the effective scope and any shadowing, or returns the updated row with `--json`. An unknown or unavailable ID exits 4 without changing preferences. With `init --scope global`, pass `--workspace PATH` to check whether a local copy shadows the new plugin.

Use 1–64 ASCII letters, digits, hyphens or underscores for `NAME`. Names cannot start with a hyphen or use a reserved device name. Flint creates `.flint/plugins/NAME` under the project or `plugins/NAME` under the private store (`%LOCALAPPDATA%/Flint` on Windows, `~/.flint` on Unix). Existing directories require `--force`, which replaces only `plugin.json`, `rules/style.md`, `skills/sample/SKILL.md` and `hooks.json`. Linked directories are refused even with `--force`.

Keep each of `plugins/`, `rules/` and `skills/` within 128 entries, including hidden files. At the limit, `--force` can still replace existing templates.

To try the example, edit the Python indentation rule in `rules/style.md` or change the review steps in `skills/sample/SKILL.md`. Run `flint plugins list` and check that the row is enabled with one rule and one skill. Review the Markdown before the next turn, then ask for a short Python function or a sample review.

The sample hook starts disabled. Enabling a plugin grants no hook trust and registers no MCP servers. Follow [Hook authorization](HOOKS.md#authorize-a-workspace-or-plugin) to review the command and arguments, then pin the executable, any file arguments and the final configuration with lowercase BLAKE3 digests in the private `hooks.json`. The generated `_comment` gives the exact configuration key for this scope. Review changes before renewing trust.

### Sending, streaming and metering

| Command | Description |
| --- | --- |
| `flint send <SESSION> [--planner\|--cli] [--full-auto\|--mode MODE] [--detach] [--text]` | Read a prompt from `stdin` and run a turn |
| `flint history <SESSION> [--before N]` | Page through recent turns |
| `flint events <SESSION> [--after N] [--follow]` | Read a JSON page, or stream one event per line with `--follow` |
| `flint terminal <SESSION> <TURN_ID> [--follow]` | Read or tail hosted terminal output |
| `flint usage [--days N] [--json]` | Summarize local sessions, messages, requests, tokens and charges. `flint stats` accepts the same options. |
| `flint usage <SESSION>` | Print cumulative session token and cost totals. Requires the daemon. |
| `flint cancel <SESSION> <TASK_ID>` | Request cancellation of a running task |

Select the execution route and permission policy separately.

- `--planner` uses the configured planner. It can delegate work to the executor in a workspace when the mode permits edits. The default route uses the executor. Either route follows the session policy.
- `--cli` requires a [registered adapter](../crates/cli-host/README.md) selected in the Windows desktop session. It excludes `--planner` and mode flags. Review each launch and, for adapters that use a worktree, approve its preparation separately.
- `--mode` applies to one model turn. A conflicting saved session policy is rejected. Sessions without a workspace remain read-only.

| Mode | Effect |
| --- | --- |
| `ask` | Blocks built-in edits. A [workspace command](SECURITY.md#workspace-commands) can still run with your one-time approval. |
| `plan` | Require approval of the proposed file scope before editing |
| `sandbox-auto` | Default workspace policy when unset. Ordinary edits require snapshots and sensitive actions prompt for review. |
| `full-auto` | Allow eligible operations, including deletion, without repeated prompts. `--full-auto` is shorthand. |

With `--text`, reply text goes to standard output and progress and approval notices go to standard error. `--detach` returns a JSON receipt containing `session_id`, `task_id` and `after`, on standard error if combined with `--text`. Disconnecting with `Ctrl+C` after submission leaves the task running. Use `flint cancel` to request cancellation.

If submission was unconfirmed, check events before sending again. Resume with `flint events SESSION --after N --follow` using the last sequence you received. Use task and request IDs from the same pending event for approval.

#### Usage reports

By default, `flint usage` and `flint stats` cover all history, including empty sessions. Set `--days N` to a positive integer to count only turns started in the last N × 24 hours and their sessions. This excludes turns with missing or future start times.

Each nonempty user or assistant message counts once. Each request contributes only its latest usage snapshot. If any request lacks a token count, the JSON total for that category is `null`.

`costs.known` groups charges by original currency and separates reported costs from estimates. Amounts are decimal strings, including `"0"` for a group with no charge. The CLI masks currency labels unless they consist of three ASCII letters. Requests without an amount count separately in `costs.unknown_pricing_requests`.

Keep `--days` and `--json` on aggregate reports. For a single session use `flint usage chat-1` with no reporting flags. To compare totals with the desktop, check the [daily budget window](PROTOCOLS.md#budget-reminders).

### Approvals, diffs and rollback

Finish tasks in overlapping folders before undoing a turn. Preview first. [Restore changes](USER_GUIDE.md#review-a-turn) is available only on the desktop when the record can be restored.

| Command | Description |
| --- | --- |
| `flint approve <SESSION> <TASK_ID> <REQUEST_ID> --allow-once \| --deny` | Disclose and resolve a single approval request |
| `flint changes <SESSION> [--before N]` | Inspect changed files, diffs, and worktree bindings |
| `flint check-worktree <SESSION> <TURN_ID>` | Verify worktree files against recorded native edits |
| `flint undo <SESSION> <TURN_ID> [--confirm]` | Preview affected files, or roll back via turn snapshots with `--confirm` |

### Git worktree delivery

| Command | Description |
| --- | --- |
| `flint git branches <WORKSPACE_ID>` | List local and remote-tracking branches |
| `flint git remotes <WORKSPACE_ID>` | List redacted remote URLs |
| `flint git summary <SESSION> <TURN_ID>` | Inspect worktree commits, diff stats, and fast-forward status |
| `flint git switch <WORKSPACE_ID> <BRANCH> [--create] [--approve \| --deny]` | Switch or create a branch |
| `flint git commit <SESSION> <TURN_ID> --message <MSG> [--approve \| --deny]` | Commit changes in the task worktree |
| `flint git merge <SESSION> <TURN_ID> <TARGET_BRANCH> [--approve \| --deny]` | Merge the task branch into the target branch |
| `flint git discard <SESSION> <TURN_ID> --confirm [--approve \| --deny]` | Discard an unmerged worktree |
| `flint git push <WORKSPACE_ID> <REMOTE> <SRC> <DST> [--approve \| --deny]` | Push a branch to a remote |

> Writes under `flint git` and MCP registration show targets and impact on `stderr`. Without `--approve` the request is denied. For discard, `--confirm` alone is insufficient. The separate `worktrees merge` and `worktrees prune` commands use `--apply`.

### MCP, templates and shortcuts

| Command | Description |
| --- | --- |
| `flint mcp list` | List registered MCP servers |
| `flint mcp register <ID> <ABS_PROGRAM> [--workspace ID] [--read-only] [--arg VAL]... [--approve \| --deny]` | Register a local MCP server after review |
| `flint mcp remove <ID> --confirm` | Remove an MCP server registration |
| `flint prompts [--workspace ID]` | List available Slash prompt templates |
| `flint shortcuts` / `flint shortcuts set ACTION=CHORD...` / `flint shortcuts reset` | Inspect, replace or reset the saved shortcut list |

---

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success (synchronous `send` completed, or `--detach` accepted) |
| `1` | A failed check, a warning under `doctor --strict`, a runtime error, or a synchronous task that failed, was cancelled or exceeded its budget |
| `2` | Invalid arguments or flag combination |
| `3` | Daemon unreachable or connection lost |
| `4` | Requested session, workspace, memory entry, plugin or local history store unavailable |
