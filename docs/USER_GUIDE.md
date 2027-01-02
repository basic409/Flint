# Desktop user guide

[Home](../README.md) · **English** · [简体中文](zh-CN/USER_GUIDE.md)

[Workspaces](#workspaces) · [Runtime](#workspace-runtime) · [Connections](#remote-connections) · [Models](#models-and-context) · [Composer](#slash-commands-and-references) · [Memory](#session-goals-and-project-memory) · [Search](#session-search-and-tags)

[Permissions](#session-permissions) · [Inspector](#review-a-turn) · [Preflight](#check-a-worktree-before-merging) · [Plugins](#hooks-and-plugins) · [Shortcuts](#navigation-and-shortcuts) · [Export](#export-a-session) · [Maintenance](#updates-and-backups)

These steps use the [Windows x64 app](../README.md#quick-start). Chinese labels match the controls on screen.

## Workspaces

1. Click **添加项目工作区** in the sidebar and select the project root. For Git, choose a repository with a base commit. Back up uncommitted changes before requesting edits.
2. Right-click the workspace heading to set or clear its display alias. The folder keeps its name. Click **在此项目新建对话** and verify the project above the input.
3. Try “Which files implement search? Explain the call path without changing files.” A prompt communicates intent. Use the [permission controls](#session-permissions) to enforce limits. For chat without project access, choose **仅对话（无工作区）** in a new session.
4. Use the session menu to rename, pin or archive. Restore a session from the archive list. To unbind a workspace, finish its tasks and choose **解绑工作区**. The folder stays on disk. Deleting session history is a separate, permanent action.

## Workspace runtime

Open a session in the project, then **设置 → 工作区设置 → 运行环境**. Check the workspace name before selecting **本机环境** (default), **WSL2 发行版** or **Docker 容器**. Choose **保存运行环境**. Flint saves the selection for this workspace only. **Tools and verification still run on the host.** Saving does not start a distribution, pull an image or isolate a command.

- For WSL2, use a Windows workspace on a drive with a letter and enter the distribution name, such as `Ubuntu-24.04`. UNC paths and names containing spaces are rejected.
- For Docker, enter an image reference such as `ubuntu:24.04`. The network and read-only options describe the container configuration. The planned workspace mount remains writable. If saving fails, check for commas or quotes in the path and for a `docker.sock` entry at the workspace root. Use a separate project folder away from the control socket.

## Remote connections

The default connection uses the local daemon. To work with another daemon, first arrange a trusted SSH tunnel that forwards a local loopback port to its IPC endpoint. Flint does not set up the tunnel.

1. Open **设置 → 连接与远端服务 → 新增连接**. Choose **本机端口转发**, name the connection and enter the local port and one of `127.0.0.1`, `localhost` or `::1`. Flint maps `localhost` to IPv4. Notes are stored in plain text.
2. Enable the connection and choose **保存连接**. Use **检测连通性** to check reachability. This test cannot identify the service behind the port. Custom Unix socket profiles support probing only on Linux and macOS.
3. **Save drafts elsewhere before switching.** Choose **设为默认** to switch to the selected daemon. Flint clears drafts and loads that daemon's sessions. Check the connection and workspace before sending a task. The standalone CLI still uses its local service.

## Models and context

Press `Ctrl+,` and configure the engines you want to use. Local programs run on the daemon host.

- **API model.** In **厂商与密钥**, select **添加厂商**, choose the protocol, enter a name and base URL, supply your own API key in the key field and save. See [endpoint rules](PROTOCOLS.md). In **模型与费率**, select the provider and choose **获取模型**. Add and enable a model. If the catalog is unavailable, use **添加模型** with the exact upstream ID. Check the context limit and rates before overriding defaults.
- **Local CLI.** Sign in through the program. In **本地 CLI 引擎**, **探测本机 CLI** runs programs on the search path to check versions. Verify the programs first. Flint recognizes Codex, Claude Code, Antigravity and Gemini CLI. Choose **添加** for a detected program or add a trusted custom CLI. Check that the profile is enabled.

For a single engine, select it in the composer. Using a CLI directly gives you read-only Q&A in Flint. For multi-step work, use [cross-engine routing](ARCHITECTURE.md#cross-engine-routing).

1. In **编排与路由**, set **默认执行模型** and **主力规划（可选）**. Each role can use an enabled API model or CLI. In a workspace session outside read-only mode, select orchestration in the model menu.
2. Try “Add a test for blank search input and report the result.” Follow **计划** as the planner inspects the project, delegates work within a file scope and reviews the report. Both roles may receive project context and incur charges. Review each CLI launch in **审批**, including follow-up steps.
3. Click the circular usage indicator to compare the two roles when both have usage. During streaming, **裁剪工具输出释放上下文** can mark eligible tool results for summaries in later requests. Local history is preserved. If the control is absent or context is still full, start a new session with a concise summary and relevant file names.

For spending reminders, open [budget settings](PROTOCOLS.md#budget-reminders). To inspect a registered MCP server and limit the tools visible to models, see [connection tests and tool access](MCP_TEMPLATES.md#test-a-connection-and-limit-tools).

## Slash commands and references

Start an empty draft with `/` to browse commands, prompt templates and local skills. Move with `↑` or `↓`, choose with `Tab` or `Enter`, and close with `Esc`.

| Input | Action |
| --- | --- |
| `/new` · `/goal` | Start a session or open its goal editor in **计划**. |
| `/model` · `/mode` | Select an engine or change collaboration and permission settings. |
| `/diff` · `/compact` | Open **变更** or compact context when available. For compaction, `Tab` completes the command and `Enter` runs it. |
| `/模板` | Browse templates. Select text before typing `/` to fill `{{selection}}`. The active file supplies `{{file}}`. Flint prompts for missing values. Manage snippets in **设置 → 常用提示模板**. |
| `/skills` · `/skill:name` | Inspect local skills or insert a skill invocation. Keep it at the start of the message and add the task after it. |

In a workspace, type `@` and part of a file or folder name. Select a result and check the attached path before sending. This sends a relative path without copying the file contents. The model still needs permission to read it.

For a reusable skill, put `SKILL.md` in its own subfolder under the project's `.flint/skills` or the Flint user data directory's `skills` folder. Include `name` and `description` between two `---` lines at the top, followed by the instructions. Refresh **设置 → 本地技能**. A workspace skill takes precedence over a user skill with the same name. Review its source before invoking it. Its instructions apply to this turn only and grant no extra access.

## Session goals and project memory

- **One conversation.** Choose `/goal`, enter an objective, add acceptance criteria with **添加验收项** and choose **保存目标**. Check items in **计划** as you verify them. Edit the goal to mark **目标已完成**, or choose **清空目标** to remove it. The saved goal and checklist can be included in later model requests, even after context compaction.
- **One project.** In a project session, open **设置 → 工作区设置 → 项目记忆**. Check the workspace name, select **添加记忆**, enter a title and text, then choose **保存记忆**. Enabled notes may be sent as reference material in other sessions in this workspace. Pin important notes to give them priority when space is limited. Turn off **启用** and save to keep a note out of future requests. Unbinding the workspace deletes its notes.

Keep sensitive information out of goals and notes. To inspect note titles and status without the bodies, run `flint memory list --workspace .` at the registered project root on the daemon host.

## Session search and tags

1. In the sidebar session menu choose **编辑标签**. Press `Enter` after each tag, then **保存**. A session can have up to eight tags of up to 24 visible characters each. Use **全部标签** in the sidebar to switch or clear the tag filter.
2. Press `Ctrl+K` for full-text search and quick commands. Enter a phrase from the title, user messages, assistant replies or summaries. Narrow the results by workspace, tag or **仅收藏** for pinned sessions.
3. Check the excerpt and archive status, then select the result to open its session. For missing results, see [search troubleshooting](FAQ.md#why-cant-i-find-a-session).

## Session permissions

In an **idle** workspace session using a model, open the permission menu in the composer. Your choice is saved per session. Check the label after switching sessions.

| Choice | When to use it | What to expect |
| --- | --- | --- |
| 受控审批 (controlled approval) | Default for new workspace tasks | Ordinary edits can proceed after a snapshot. Sensitive operations such as deletion prompt for review. |
| 自主执行 (full auto) | Trusted work in a prepared workspace | Some higher-risk operations, including in-workspace deletion, can run without a prompt. Snapshots and delegated file limits still apply. |

In **审批**, check the session, target, arguments and effect. Choose **仅允许一次** for this request or **拒绝**. Git writes and MCP registration have separate reviews. A local CLI can access files and the network with your OS permissions. Approve only programs you trust.

Chat without a workspace stays read-only. Existing read-only and plan-approval sessions keep their policy. A registered read-only CLI requires approval for each launch. See [security](SECURITY.md) and [CLI modes](CLI.md#sending-streaming-and-metering).

## Review a turn

Open the Inspector with `Ctrl+Alt+B`.

1. In **变更**, locate the turn and expand a file to read its diff. Use **继续读取** for a long diff and **加载更早变更** for older entries. On a file read, **侧栏查看** opens a preview in **文件** or jumps to the related change.
2. **终端** shows read-only output from supported hosted processes. Check the final task state too. Older lines may roll out of the buffer. To follow elsewhere, substitute the task IDs in `flint terminal SESSION TURN_ID --follow`.
3. For Git edits, check the branch and worktree in **Git** before committing or merging. A completed turn leaves the worktree for review. For non-Git projects, inspect the files in the original folder.
4. Choose **撤销本轮** in the Inspector or **撤销** on the turn card to undo recorded changes. Preview in the CLI with `flint undo SESSION TURN_ID` without `--confirm`. If files changed again, preserve those edits and review conflicts first. When restoration is available, choose **恢复本轮** in the Inspector or **恢复更改** on the turn card.

For **one file**, open **快照** and select a version. Review the diff from the current file to the snapshot. Restoring a snapshot from before file creation removes the file. Wait for workspace tasks and pending approvals to finish, then choose **恢复到此快照 → 确认恢复**. Flint backs up the current state first. Use **撤销本次恢复** to return to it. A file restore cannot undo external effects such as network requests.

## Check a worktree before merging

Built-in Git edits start in a task worktree based on a commit. Uncommitted changes in the original checkout may be absent. If isolation fails, check that you selected the repository root and that it has a commit. Flint edits standalone non-Git folders directly.

1. On the daemon host, run `flint worktrees list --workspace . --json` at the registered project root. Match the branch to **Git** and copy its `worktree_id`.
2. Substitute that ID in `flint worktrees preflight WORKTREE_ID --json`. Check `target_branch`, `target_head` and `merge_check`. The read-only forecast includes staged, unstaged and non-ignored untracked files in the task worktree. The target is the committed local default branch.
3. For `Conflicts`, inspect the paths in `conflicts`. If the list shows `Unavailable` or preflight fails, check the worktree and target before retrying. Even with `Clean`, review the diff, tests and any uncommitted changes in the primary checkout before approving a merge. See [worktree commands](CLI.md#worktrees-and-project-memory) and [Git delivery](CLI.md#git-worktree-delivery).

## Hooks and plugins

To inspect a project, run `flint plugins list --json` from its root. Check the scope, enabled state and diagnostics. A workspace copy takes precedence over a global copy with the same ID, even when disabled. [Plugin switches](CLI.md#plugins) for that ID apply across workspaces.

For a desktop BYOK workspace turn, review the rules and skill documents that an enabled bundle can add to model context. Before allowing a hook to run, inspect its configuration and the programs it calls. Follow the [hook trust instructions](HOOKS.md#authorize-a-workspace-or-plugin) and review again after changes. Enabling a bundle neither approves its commands nor registers an MCP server.

## Navigation and shortcuts

- Scroll up to pause following output. Hover over the turn ruler to preview a prompt, click to jump and use the down arrow to return to live output.
- Use `Ctrl+=` and `Ctrl+-` to increase or decrease reading size. `Ctrl+0` restores the standard size.
- In **设置 → 常规与快捷键**, edit one of the [five configurable actions](../README.md#shortcuts) and choose **保存快捷键**. **恢复默认** resets them immediately. Fixed navigation and text editing can take priority.
- A partial CLI setting can swap defaults. After `flint shortcuts set search=Ctrl+N`, search uses `Ctrl+N` and new session uses `Ctrl+K`. Check the effective keys in Settings. Use `flint shortcuts reset` to clear all overrides.
- Finish Chinese IME candidate selection first. `Enter` sends and `Shift+Enter` inserts a line break after composition. Paste text or a supported screenshot with `Ctrl+V`.

## Export a session

1. Wait for the task to finish. In the sidebar session menu choose **导出会话**. Select **Markdown** or **纯文本** and review the preview.
2. Both summaries start off. The tool summary counts tool calls and file changes. The thinking summary counts only loaded entries and their characters. Neither includes the underlying tool output or reasoning text.
3. Choose **复制到剪贴板** or **保存到文件夹**. Flint creates a timestamped `.md` or `.txt` file. If saving fails, pick a writable private folder and retry. Review the full export for sensitive content before sharing. For JSON, use [CLI export](CLI.md#workspaces-and-sessions).

## Updates and backups

1. For a backup, finish tasks, fully exit Flint from the tray and stop any standalone daemon. Copy the entire [private directory](FAQ.md#where-are-my-data-and-keys) to protected storage, including `history.sqlite3`, sidecar files and `blobs`. Back up project files and Git worktrees separately. Transcripts cannot restore the store. Another account may require key re-entry.
2. Windows builds with the updater check GitHub Releases at startup. In **设置 → 应用更新**, review any available notes and choose **下载更新**. Flint checks the portable ZIP against `SHA256SUMS.txt` from the same release. This integrity check relies on the release source. Finish tasks and approvals before **重启并更新**. Both installer and portable copies update in place and retain per-user data.

If startup, downloads or approvals fail, check the [FAQ](FAQ.md) before removing files or submitting a task again.
