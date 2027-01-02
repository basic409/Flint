# Flint CLI 参考手册

[首页](../../README.zh-CN.md) · [English](../CLI.md) · **简体中文**

[快速上手](#快速上手) · [服务](#服务管理) · [工作区](#工作区与会话) · [发送](#发送流式订阅与计量) · [审批](#审批变更审查与回滚) · [Git](#git-工作树交付) · [设置](#mcp模板与快捷键) · [退出码](#退出码)

## 快速上手

1. 打开桌面端，或在单独的终端运行 `flint-daemon desktop-serve`。Windows 命令行程序位于应用目录的 `bin\flint.exe`。把 `bin` 加入 `PATH` 即可使用下方示例。
2. 依次运行 `flint status`、`flint workspaces`。如需登记当前项目根目录，在 PowerShell 使用 `flint add-workspace (Get-Location).Path`，在 POSIX Shell 使用 `flint add-workspace "$PWD"`。
3. 将返回的工作区 ID 代入 `flint new 1`。纯对话可用 `flint new`。将下方的 `chat-1` 替换为新会话 ID。发送模型请求前需[配置厂商和执行模型](USER_GUIDE.md#模型与上下文)。CLI 本身没有配置厂商的命令。

```sh
echo "Explain the project layout" | flint send chat-1 --mode ask --text
flint history chat-1
flint usage chat-1
```

`send` 交互时读取一行，管道输入最多接受 65,536 字节的 UTF-8 文本。若列表返回 `next_before`，将其值传给 `--before` 可翻页。用 `flint --help`（或 `flint -h`）核对当前安装版本的语法，用 `flint --version` 查看 CLI 包版本。

## 命令一览

### 服务管理

| 命令 | 说明 |
| --- | --- |
| `flint status` | 检查后台服务连通性、CLI 包版本、未归档会话数与工作区数 |
| `flint server-info` | 查看运行中服务的包版本、可执行路径与 PID |
| `flint daemon-stop [--force]` | 停止后台服务。有任务运行时拒绝停服，加 `--force` 可取消任务并停服。 |

### 工作区与会话

| 命令 | 说明 |
| --- | --- |
| `flint workspaces` | 列出已登记的本地工作区 |
| `flint add-workspace <ABS_PATH>` | 登记本地项目目录（须为绝对路径） |
| `flint remove-workspace <WORKSPACE_ID> --confirm` | 解除工作区登记（保留磁盘源码） |
| `flint sessions [--archived] [--before N]` | 分页列出活跃或已归档会话 |
| `flint new [WORKSPACE_ID]` | 创建会话（省略工作区时为纯对话会话） |
| `flint rename <SESSION> <TITLE>` | 重命名会话 |
| `flint archive <SESSION> [--undo]` | 归档或恢复会话 |
| `flint pin <SESSION> [--undo]` | 置顶或取消置顶会话 |
| `flint delete <SESSION> --confirm` | 永久删除本地会话记录（保留磁盘源码） |
| `flint search <QUERY> [--workspace ID] [--limit N] [--text]` | FTS5 全文检索会话标题与内容 |
| `flint export <SESSION> [--format markdown\|json] [--output FILE]` | 脱敏导出会话（默认 Markdown，运行中需等任务结束） |

### 发送、流式订阅与计量

| 命令 | 说明 |
| --- | --- |
| `flint send <SESSION> [--planner\|--cli] [--full-auto\|--mode MODE] [--detach] [--text]` | 从标准输入（`stdin`）读取提示词并发送任务 |
| `flint history <SESSION> [--before N]` | 分页查看历史轮次 |
| `flint events <SESSION> [--after N] [--follow]` | 读取一页 JSON，加 `--follow` 后每行输出一个事件 |
| `flint terminal <SESSION> <TURN_ID> [--follow]` | 读取或持续查看托管终端输出 |
| `flint usage <SESSION>` | 查看会话累计 Token 与费用汇总 |
| `flint cancel <SESSION> <TASK_ID>` | 请求停止指定任务 |

执行方式与权限分别选择。

- `--planner` 使用已配置的编排模型。工作区会话允许编辑时，编排模型可以向执行模型派发任务。默认使用执行模型。两种方式都遵守会话权限。
- `--cli` 要求已在 Windows 桌面会话中选择[登记过的适配器](../../crates/cli-host/README.md)。此选项与 `--planner` 和模式参数互斥。每次启动均需审批，使用工作树的适配器还要单独审批工作树准备操作。
- `--mode` 仅作用于本轮模型请求。与会话已保存的模式冲突时请求会被拒绝。无工作区时始终只读。

| 模式 | 作用 |
| --- | --- |
| `ask` | 只读问答 |
| `plan` | 编辑前需要批准计划中的文件范围 |
| `sandbox-auto` | 工作区未设模式时的默认策略。普通编辑需要快照，敏感操作请求审批。 |
| `full-auto` | 符合条件的操作可免去重复确认，包括删除。可简写为 `--full-auto`。 |

使用 `--text` 时，回复正文写入标准输出，进度和审批提示写入标准错误。`--detach` 返回含 `session_id`、`task_id`、`after` 的 JSON 回执，与 `--text` 合用时回执写入标准错误。提交后按 `Ctrl+C` 断开跟随，任务仍继续执行。需要取消时用 `flint cancel`。

若未确认提交结果，先核对事件再决定是否重发。用 `flint events SESSION --after N --follow` 从已读的最后一个序号继续订阅。审批时请使用同一待处理事件中的任务和请求 ID。

### 审批、变更审查与回滚

撤销前先结束目录范围重叠的任务并预览变更。可安全恢复时，只有桌面端提供[恢复更改](USER_GUIDE.md#审查一轮任务)。

| 命令 | 说明 |
| --- | --- |
| `flint approve <SESSION> <TASK_ID> <REQUEST_ID> --allow-once \| --deny` | 核对目标、操作与风险后，单次允许或拒绝审批请求 |
| `flint changes <SESSION> [--before N]` | 查看文件变更清单、Diff 与关联 Worktree |
| `flint check-worktree <SESSION> <TURN_ID>` | 核对工作树文件是否与原生编辑记录一致 |
| `flint undo <SESSION> <TURN_ID> [--confirm]` | 默认预览受影响文件。加 `--confirm` 尝试恢复本轮快照 |

### Git 工作树交付

| 命令 | 说明 |
| --- | --- |
| `flint git branches <WORKSPACE_ID>` | 列出本地分支和远程跟踪分支 |
| `flint git remotes <WORKSPACE_ID>` | 列出脱敏后的远端地址 |
| `flint git summary <SESSION> <TURN_ID>` | 查看任务工作树的提交数、变更统计与快进状态 |
| `flint git switch <WORKSPACE_ID> <BRANCH> [--create] [--approve \| --deny]` | 切换或新建分支 |
| `flint git commit <SESSION> <TURN_ID> --message <MSG> [--approve \| --deny]` | 在工作树提交变更 |
| `flint git merge <SESSION> <TURN_ID> <TARGET_BRANCH> [--approve \| --deny]` | 合并任务分支到目标分支 |
| `flint git discard <SESSION> <TURN_ID> --confirm [--approve \| --deny]` | 丢弃未合并的工作树 |
| `flint git push <WORKSPACE_ID> <REMOTE> <SRC> <DST> [--approve \| --deny]` | 推送分支到远端 |

> 所有 Git 写操作与 MCP 登记均先向 `stderr` 披露真实目标与影响，默认拒绝。仅显式传入 `--approve` 才会执行。丢弃工作树时单用 `--confirm` 不足以授权。

### MCP、模板与快捷键

| 命令 | 说明 |
| --- | --- |
| `flint mcp list` | 列出已登记的 MCP 服务 |
| `flint mcp register <ID> <ABS_PROGRAM> [--workspace ID] [--read-only] [--arg VAL]... [--approve \| --deny]` | 审批并登记本地 MCP 服务 |
| `flint mcp remove <ID> --confirm` | 解除 MCP 服务登记 |
| `flint prompts [--workspace ID]` | 列出可用 Slash 提示词模板 |
| `flint shortcuts` / `flint shortcuts set ACTION=CHORD...` / `flint shortcuts reset` | 查看、替换或重置已保存的快捷键列表 |

---

## 退出码

| 退出码 | 含义 |
| --- | --- |
| `0` | 命令执行成功（同步 `send` 已完成，或 `--detach` 已成功受理） |
| `1` | 运行时错误（无法连接 Daemon、输入为空或超限、服务拒绝、停服时存在活跃任务等） |
| `2` | 参数或选项组合错误 |
| `3` | 同步 `send` 的任务状态为失败（`Failed`）、取消（`Cancelled`）或超出预算（`BudgetExceeded`） |
