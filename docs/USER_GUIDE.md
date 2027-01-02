# Desktop user guide

[Home](../README.md) · **English** · [简体中文](zh-CN/USER_GUIDE.md)

[Workspaces](#workspaces) · [Runtime](#workspace-runtime) · [Models](#models-and-context) · [Permissions](#session-permissions) · [Inspector](#review-a-turn) · [Shortcuts](#navigation-and-shortcuts) · [Export](#export-a-session) · [Maintenance](#updates-and-backups)

These steps use the [Windows x64 app](../README.md#quick-start). Chinese labels match the controls on screen.

## Workspaces

1. Click **添加项目工作区** in the sidebar and select the project root. For Git, choose a repository with a base commit. Back up uncommitted changes before requesting edits.
2. Right-click the workspace heading to set or clear its display alias. The folder keeps its name. Click **在此项目新建对话** and verify the project above the input.
3. Try “Which files implement search? Explain the call path without changing files.” A prompt communicates intent. Use the [permission controls](#session-permissions) to enforce limits. For chat without project access, choose **仅对话（无工作区）** in a new session.
4. Use the session menu to rename, pin or archive. Restore a session from the archive list. To unbind a workspace, finish its tasks and choose **解绑工作区**. The folder stays on disk. Deleting session history is a separate, permanent action.

Open **设置 → 工作区设置 → 项目记忆** in a project session. Check the workspace name, select **添加记忆**, enter a title and text, then choose **保存记忆**. Enabled notes may be sent to the model as reference material. Keep sensitive information out. Pinning gives a note priority when context is limited. To keep a note locally without sending it, edit it, turn off **启用** and save. Unbinding the workspace deletes its notes.

## Workspace runtime

Open a session in the project, then **设置 → 工作区设置 → 运行环境**. Check the workspace name before selecting **本机环境** (default), **WSL2 发行版** or **Docker 容器**. Choose **保存运行环境**. Flint saves the selection for this workspace only. **Tools and verification still run on the host.** Saving does not start a distribution, pull an image or isolate a command.

- For WSL2, use a Windows workspace on a drive with a letter and enter the distribution name, such as `Ubuntu-24.04`. UNC paths and names containing spaces are rejected.
- For Docker, enter an image reference such as `ubuntu:24.04`. The network and read-only options describe the container configuration. The planned workspace mount remains writable. If saving fails, check for commas or quotes in the path and for a `docker.sock` entry at the workspace root. Use a separate project folder away from the control socket.

## Models and context

1. Press `Ctrl+,` and open **厂商与密钥**. Select **添加厂商**, choose the protocol, enter a name and base URL, supply your own API key in the key field and save. See [endpoint rules](PROTOCOLS.md).
2. In **模型与费率**, select the provider and choose **获取模型**. Add and enable a model. If the catalog is unavailable, use **添加模型** with the exact upstream ID. Check the context limit and rates before overriding defaults.
3. In **编排与路由**, set **默认执行模型**. For a small edit, select a model directly in the composer. For multi-step work, also set **编排模型** and choose **编排** from the model menu in a workspace session.
4. Give a verifiable goal such as “Add a test for blank search input and report the result.” The planner can inspect the project, delegate edits within a file scope to the executor and review its report. Follow the steps in **计划**. Both roles may receive project context and incur charges.
5. Click the circular usage indicator. Compare the two roles when both have usage. During streaming, **裁剪工具输出释放上下文** can mark eligible tool results for summaries in later requests. Local history is preserved. If the control is absent or context is still full, start a new session with a concise summary and relevant file names.

For spending reminders, open [budget settings](PROTOCOLS.md#budget-reminders). To inspect a registered MCP server and limit the tools visible to models, see [connection tests and tool access](MCP_TEMPLATES.md#test-a-connection-and-limit-tools).

## Session permissions

In an **idle** workspace session using a model, open the permission menu in the composer. Your choice is saved per session. Check the label after switching sessions.

| Choice | When to use it | What to expect |
| --- | --- | --- |
| 受控审批 (controlled approval) | Default for new workspace tasks | Ordinary edits can proceed after a snapshot. Sensitive operations such as deletion prompt for review. |
| 自主执行 (full auto) | Trusted work in a prepared workspace | Some higher-risk operations, including in-workspace deletion, can run without a prompt. Snapshots and delegated file limits still apply. |

In **审批**, check the session, target, arguments and effect. Choose **仅允许一次** for this request or **拒绝**. Check pending requests when a task appears stuck.

Chat without a workspace stays read-only. Existing read-only and plan-approval sessions keep their policy. A registered read-only CLI requires approval for each launch. See [security](SECURITY.md) and [CLI modes](CLI.md#sending-streaming-and-metering).

## Review a turn

Open the Inspector with `Ctrl+Alt+B`.

1. In **变更**, locate the turn and expand a file to read its diff. Use **继续读取** for a long diff and **加载更早变更** for older entries. On a file read, **侧栏查看** opens a preview in **文件** or jumps to the related change.
2. **终端** shows read-only output from supported hosted processes. Check the final task state too. Older lines may roll out of the buffer. To follow elsewhere, substitute the task IDs in `flint terminal SESSION TURN_ID --follow`.
3. For Git edits, check the branch and worktree in **Git** before committing or merging. A completed turn leaves the worktree for review. For non-Git projects, inspect the files in the original folder.
4. Choose **撤销本轮** in the Inspector or **撤销** on the turn card to undo recorded changes. Preview in the CLI with `flint undo SESSION TURN_ID` without `--confirm`. If files changed again, preserve those edits and review conflicts first. When restoration is available, choose **恢复本轮** in the Inspector or **恢复更改** on the turn card.

## Navigation and shortcuts

- Start a draft with `/` to search commands, prompt templates and enabled local skills. Move with `↑` or `↓`, choose with `Tab` or `Enter`, and close with `Esc`. For `/compact`, `Tab` completes the command and `Enter` runs it.
- Use `/goal` for the session checklist, `/new` for a new chat, `/mode` for collaboration and permissions, `/model` for the model, `/diff` for changes and `/skills` to manage skills. Choosing a skill inserts its invocation into the draft. Add your instructions before sending.
- Type `/模板` to browse templates, or search your saved snippets by title, category or text. Select text in the composer and type `/` to fill `{{selection}}`. The active file supplies `{{file}}`. Flint asks for any missing values. Manage snippets in **设置 → 常用提示模板**. Use `@` to reference workspace files or folders.
- Scroll up to pause following output. Hover over the turn ruler to preview a prompt, click to jump and use the down arrow to return to live output. `Ctrl+K` searches sessions.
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
