# Flint CLI 参考手册

[English](../CLI.md) &nbsp;|&nbsp; **简体中文**

`flint` 是连接本地常驻 `flint-daemon` 的薄命令行客户端，与桌面端实时共享同一套会话、工作区、审批队列、用量账本和后台任务。体检和用量汇总可加 `--json` 供脚本读取。

---

## 快速上手

### 1. 确认服务在线

打开 Flint 桌面端，或在终端启动无头服务：

```bash
flint-daemon desktop-serve &
flint status
```

> **Windows 提示**：安装目录根路径下的 `flint.exe` 为桌面客户端，命令行程序位于 `bin\flint.exe`（安装向导勾选加入 `PATH` 后可直接运行 `flint`）。

### 2. 发起第一次对话

发送前请先完成至少一个厂商与模型的配置。问题正文统一从标准输入读取：

```bash
# 注册项目并新建会话
flint add-workspace /path/to/repo
flint new 1

# 单模型流式直出文本
echo "梳理这个项目的模块边界" | flint send chat-1 --text

# 使用主编排模型 + 工作区内自主执行
echo "定位并修复单测失败" | flint send chat-1 --planner --full-auto --text
```

---

## 命令一览

### 服务管理

| 命令 | 说明 |
| --- | --- |
| `flint doctor [--json]` | 离线检查存储目录、SQLite、守护进程连接、Git 版本以及厂商、模型和 MCP 服务数量。出现警告或错误时退出码为 1。 |
| `flint status` | 检查 Daemon 连通性、版本、活跃会话数与工作区数 |
| `flint server-info` | 查看运行中 Daemon 的版本、可执行路径与 PID |
| `flint daemon-stop [--force]` | 优雅停服（有活跃任务时拒绝；加 `--force` 取消任务并停服） |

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
| `flint sessions export <SESSION> [--format md\|txt\|json] [--output FILE] [--force] [--include-tools] [--include-thinking]` | 按时间顺序脱敏导出。默认将 Markdown 写入标准输出，省略工具摘要和已记录的思考内容。 |
| `flint export <SESSION> [--format markdown\|json] [--output FILE]` | 脱敏导出会话记录（默认 Markdown） |

两个导出命令都要求本地守护进程正在运行且会话空闲。导出不会连接模型厂商。守护进程会比对已配置的密钥，CLI 会遮盖含有可识别凭据或私密路径的字段。分享前请复核自由文本，尤其是可选的工具摘要和已记录的思考内容。

`sessions export` 默认写入标准输出。指定 `--output FILE` 时，先在目标目录内写完临时文件，再原子发布。覆盖已有普通文件需显式指定 `--force`。请使用本地目标，Windows 下不接受 UNC 路径。旧命令 `export` 仍默认覆盖文件并包含工具摘要。

### 发送、流式订阅与计量

| 命令 | 说明 |
| --- | --- |
| `flint send <SESSION> [--planner\|--cli] [--full-auto\|--mode MODE] [--detach] [--text]` | 从标准输入读取提示词并发送任务 |
| `flint history <SESSION> [--before N]` | 分页查看历史轮次 |
| `flint events <SESSION> [--after N] [--follow]` | 读取或持续订阅会话事件流（JSONL） |
| `flint terminal <SESSION> <TURN_ID> [--follow]` | 读取或实时追尾托管终端输出 |
| `flint usage [--days N] [--json]` | 汇总本地会话、消息、请求、Token 和费用。别名 `flint stats` 接受相同选项。 |
| `flint usage <SESSION>` | 查看会话累计 Token 与费用汇总 |
| `flint cancel <SESSION> <TASK_ID>` | 请求停止指定任务 |

`doctor` 和用量汇总只读本地历史库，不会启动守护进程或迁移数据库。守护进程停止时，体检的连接检查会失败。查询单个会话的用量需要守护进程运行。

全量统计包含空会话。指定正整数 `--days N` 后，仅统计最近 N × 24 小时内开始的轮次及对应会话，排除没有时间记录或开始时间在未来的轮次。用户与助手每条非空消息各计一次。每个请求只计最新快照。任一请求缺少某类 Token 计数时，JSON 中该类合计为 `null`。

`costs.known` 按原币种和上报或估算来源分别汇总已知费用。金额为十进制字符串，免费组的金额为 `"0"`。币种标签仅显示由三个 ASCII 字母组成的代码。缺少金额的请求单独计入 `costs.unknown_pricing_requests`。

**`send` 常用选项：**
- `--planner` / `--cli`：分别切换为「主编排 + 子执行」模式或已登记的外部 CLI（默认使用执行模型）。
- `--mode <ask\|plan\|sandbox-auto\|full-auto>`：指定本轮权限策略；`--full-auto` 为 `--mode full-auto` 的简写。
- `--text`：将回复正文直出到 `stdout`，进度、审批提醒与错误输出到 `stderr`。
- `--detach`：提交受理后立即返回回执（含 `session_id`、`task_id`、`after` 游标），任务在后台继续运行。按 `Ctrl+C` 断开跟随也不会取消已提交任务。

### 审批、变更审查与回滚

| 命令 | 说明 |
| --- | --- |
| `flint approve <SESSION> <TASK_ID> <REQUEST_ID> --allow-once \| --deny` | 核对目标、操作与风险后，单次允许或拒绝审批请求 |
| `flint changes <SESSION> [--before N]` | 查看文件变更清单、Diff 与关联 Worktree |
| `flint check-worktree <SESSION> <TURN_ID>` | 核对工作树文件是否与原生编辑记录一致 |
| `flint undo <SESSION> <TURN_ID> [--confirm]` | 默认预览受影响文件；加 `--confirm` 按轮快照无损回滚 |

### Git 工作树交付

| 命令 | 说明 |
| --- | --- |
| `flint git branches <WORKSPACE_ID>` | 列出本地与远端分支 |
| `flint git remotes <WORKSPACE_ID>` | 列出脱敏后的远端地址 |
| `flint git summary <SESSION> <TURN_ID>` | 查看任务工作树的提交数、变更统计与快进状态 |
| `flint git switch <WORKSPACE_ID> <BRANCH> [--create] [--approve \| --deny]` | 切换或新建分支 |
| `flint git commit <SESSION> <TURN_ID> --message <MSG> [--approve \| --deny]` | 在工作树提交变更 |
| `flint git merge <SESSION> <TURN_ID> <TARGET_BRANCH> [--approve \| --deny]` | 合并任务分支到目标分支 |
| `flint git discard <SESSION> <TURN_ID> --confirm [--approve \| --deny]` | 丢弃未合并的工作树 |
| `flint git push <WORKSPACE_ID> <REMOTE> <SRC> <DST> [--approve \| --deny]` | 推送分支到远端 |

> 所有 Git 写操作与 MCP 登记均先向 `stderr` 披露真实目标与影响，默认拒绝；仅显式传入 `--approve` 才会执行。

### MCP、模板与快捷键

| 命令 | 说明 |
| --- | --- |
| `flint mcp list` | 列出已登记的 MCP 服务 |
| `flint mcp register <ID> <ABS_PROGRAM> [--workspace ID] [--read-only] [--arg VAL]... [--approve \| --deny]` | 审批并登记本地 MCP 服务 |
| `flint mcp remove <ID> --confirm` | 解除 MCP 服务登记 |
| `flint prompts [--workspace ID]` | 列出可用 Slash 提示词模板 |
| `flint shortcuts` / `set ACTION=CHORD...` / `reset` | 查看、修改或重置快捷键配置 |

---

## 退出码

| 退出码 | 含义 |
| --- | --- |
| `0` | 命令执行成功（同步 `send` 已完成，或 `--detach` 已成功受理） |
| `1` | `doctor` 发现警告或错误，或命令发生运行时错误，例如无法连接守护进程或请求被拒绝 |
| `2` | 参数或选项组合错误 |
| `3` | 同步跟随 `send` 期间任务以失败、取消或超出预算结束 |
