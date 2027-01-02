# Flint CLI 参考手册

[首页](../../README.zh-CN.md) · [English](../CLI.md) · **简体中文**

[快速上手](#快速上手) · [服务](#服务管理) · [存储](#存储维护) · [工作区](#工作区与会话) · [工作树与记忆](#工作树与项目记忆) · [插件](#插件) · [发送](#发送流式订阅与计量) · [用量](#用量汇总) · [审批](#审批变更审查与回滚) · [Git](#git-工作树交付) · [设置](#mcp模板与快捷键) · [退出码](#退出码)

`flint` 连接本地后台服务 `flint-daemon`，与桌面端共享会话、工作区、审批、用量统计和运行中的任务。脚本可用 `--json` 读取诊断结果和用量汇总。

## 快速上手

1. 打开桌面端，或在单独的终端运行 `flint-daemon desktop-serve`。Windows 命令行程序位于应用目录的 `bin\flint.exe`。把 `bin` 加入 `PATH` 即可使用下方示例。
2. 依次运行 `flint status`、`flint workspaces`。如需登记当前项目根目录，在 PowerShell 使用 `flint add-workspace (Get-Location).Path`，在 POSIX Shell 使用 `flint add-workspace "$PWD"`。
3. 将返回的工作区 ID 代入 `flint new 1`。纯对话可用 `flint new`。将下方的 `chat-1` 替换为新会话 ID。发送模型请求前需[配置厂商和执行模型](USER_GUIDE.md#模型与上下文)。CLI 本身没有配置厂商的命令。

```sh
flint doctor --json
echo "Explain the project layout" | flint send chat-1 --mode ask --text
flint history chat-1
flint usage chat-1
flint sessions export chat-1 --format txt
flint usage --days 7 --json
```

`send` 交互时读取一行，管道输入最多接受 65,536 字节的 UTF-8 文本。若列表返回 `next_before`，将其值传给 `--before` 可翻页。用 `flint --help`（或 `flint -h`）核对当前安装版本的语法，用 `flint --version` 查看 CLI 包版本。

## 命令一览

### 服务管理

| 命令 | 说明 |
| --- | --- |
| `flint doctor [--json] [--strict]` | 检查本地存储、SQLite、后台服务连接、本地密钥库组件、Git 可执行文件路径、厂商和模型及 MCP 服务数量、插件包和本地 CLI 引擎路径。 |
| `flint completions bash\|zsh\|fish\|powershell` | 将指定 Shell 的补全脚本写入标准输出，无需启动后台服务。 |
| `flint status` | 检查后台服务连通性、CLI 包版本、未归档会话数与工作区数 |
| `flint server-info` | 查看运行中服务的包版本、可执行路径与 PID |
| `flint daemon-stop [--force]` | 停止后台服务。有任务运行时拒绝停服，加 `--force` 可取消任务并停服。 |

`doctor` 和用量汇总只读本地历史记录，不会启动后台服务或迁移数据库。后台服务停止时，连接检查会失败，仍可查询用量汇总。

`doctor --json` 在检查失败时也会向标准输出写入一个 JSON 对象。各项状态为 `ok`、`warn` 或 `error`。无桌面会话时可能无法确认密钥库可用，此时显示 `warn`。体检仅检查本地文件并以只读方式查询后台服务版本。它不会启动 Git、密钥库工具、插件脚本或 CLI 引擎，不联系模型厂商，也不读取已保存的凭据。检查通过表示已找到 Git 路径或密钥库的本地依赖，不代表已验证 Git 版本或解锁密钥库。只有警告时默认返回 0，加 `--strict` 返回 1。发生错误时返回 1，后台服务不可达时优先返回 3。仅当退出码为 0 时，顶层 `ok` 为 true。`strict` 字段表示是否启用了严格模式。

以下两项只读检查还会在 JSON 顶层提供摘要。无法获取摘要时，对应字段为 `null`，检查状态为 `warn`。

- `plugins` 与 `flint plugins list` 一样，盘点当前目录和全局的插件，包括已停用的插件。摘要包含插件数量 `count`、问题总数 `diagnostics`、缺失或损坏的清单数量 `invalid_manifests`。`paths` 数组按脱敏路径模板汇总这些清单的数量。发现问题或只能检查全局插件（`global_only: true`）时会发出警告。
- 当运行中的后台服务与 CLI 版本一致时，`cli_engines` 从本地历史库只读获取所有已配置的引擎，包括已停用的引擎。摘要包含总数 `count`、路径可用数 `available` 和不可用数 `unavailable`，不显示名称、路径或参数。可执行文件路径缺失或不可用时会发出警告。检查只查看本地文件，不启动引擎、不联系厂商，也不验证登录状态。

### 存储维护

这两个命令直接操作已有的本地历史库，无需连接后台服务。加上 `--json` 可向标准输出写入一份 JSON 报告。

| 命令 | 作用 |
| --- | --- |
| `flint storage check [--json]` | 只读执行 SQLite 的 `quick_check` 和 `foreign_key_check`，报告数据库与 WAL 字节数、会话数、事件数、去重后的引用 Blob 数和孤儿 Blob 数。 |
| `flint storage gc [--apply] [--grace-minutes N] [--json]` | 预演可回收的孤儿 Blob 数和预计释放字节数。只有 `--apply` 才会删除文件并收敛 WAL。 |

`check` 报告 `database_bytes`、`wal_bytes`、`session_count`、`event_count`、`referenced_blobs` 和 `orphan_blobs`。统计孤儿 Blob 时不考虑文件的修改时间，跳过正在发布的文件，不重新计算 Blob 内容哈希。检查失败时返回 1，诊断信息写入标准错误。仅发现孤儿 Blob 不会导致检查失败。

`gc` 默认保护最近 10 分钟内修改的文件。`--grace-minutes` 接受不小于 1 的整数，单位为分钟。只读预演不会改动 WAL，报告包含 `dry_run: true`、`grace_minutes`、`eligible_files` 和 `eligible_bytes`。以下两条命令使用相同的 30 分钟宽限期，请先查看预演结果，再单独执行第二条。

```sh
flint storage gc --grace-minutes 30 --json
flint storage gc --grace-minutes 30 --apply --json
```

**`--apply` 会直接删除符合条件的文件，不再询问。** 建议先退出桌面端并停止后台服务。若无法取得写锁或 Blob 发布锁，命令返回 1，不删除任何文件。Flint 会跳过已引用或带有待发布标记的 Blob，报告实际删除数 `removed_files` 和文件长度之和 `bytes_freed`。若 `wal_checkpoint` 为 `failed`，命令返回 1，已完成的删除仍然生效。

### 工作区与会话

| 命令 | 说明 |
| --- | --- |
| `flint workspaces` | 列出已登记的本地工作区 |
| `flint add-workspace <ABS_PATH>` | 登记本地项目目录（须为绝对路径） |
| `flint remove-workspace <WORKSPACE_ID> --confirm` | 解除工作区登记（保留磁盘源码） |
| `flint sessions [--archived] [--before N]` | 分页列出活跃或已归档会话 |
| `flint sessions list [--tag TAG] [--workspace ID] [--limit N] [--archived] [--json]` | 默认列出最近更新的 20 个活跃会话及其标签。JSON 包含 `sessions[].tags`，`total` 按筛选后的全部会话计算，不受条数限制。 |
| `flint sessions search QUERY [--tag TAG] [--workspace ID\|PATH] [--archived] [--limit N] [--json]` | 用 FTS5 全文检索标题和消息。每行显示会话 ID、工作区 ID、UTC 更新时间、标签、标题和命中片段。 |
| `flint sessions tag ID [--add TAG...] [--remove TAG...] [--clear] [--json]` | 用完整 ID 查看或编辑活跃及归档会话的标签。单独使用 `--clear` 清空标签。 |
| `flint sessions show ID [--json]` | 查看最近 20 轮和变更文件。完整 ID 优先，前缀须在活跃与归档会话中唯一。歧义时向标准错误列出候选 ID 并返回 2。 |
| `flint sessions fork ID [--turn N] [--title TITLE] [--json]` | 用完整会话 ID 分叉，包含指定的已完成轮次，默认取最近已完成轮。 |
| `flint new [WORKSPACE_ID]` | 创建会话（省略工作区时为纯对话会话） |
| `flint rename <SESSION> <TITLE>` | 重命名会话 |
| `flint archive <SESSION> [--undo]` | 归档或恢复会话 |
| `flint pin <SESSION> [--undo]` | 置顶或取消置顶会话 |
| `flint delete <SESSION> --confirm` | 永久删除本地会话记录（保留磁盘源码） |
| `flint search <QUERY> [--workspace ID] [--limit N] [--text]` | FTS5 全文检索会话标题与内容 |
| `flint sessions export <SESSION> [--format md\|txt\|json] [--output FILE] [--force] [--include-tools] [--include-thinking]` | 按时间顺序脱敏导出会话记录。默认将 Markdown 写入标准输出，省略工具摘要和已记录的思考内容。 |
| `flint export <SESSION> [--format markdown\|json] [--output FILE]` | 脱敏导出会话（默认 Markdown，运行中需等任务结束） |

会话命令需要版本匹配的本地后台服务。后台服务会检查标题、消息、变更路径和标签中是否包含已配置的密钥。无法核对密钥时，列表和详情会隐藏这些字段。CLI 会遮盖可识别的凭据和私密路径，并移除命中片段中的高亮控制符。分享前请检查输出。

运行 `flint sessions fork chat-1 --turn 3 --title "Alternative" --json`，即可创建包含前 3 轮的独立会话。后台服务在同一事务内确定分叉点。轮次从 1 开始。省略 `--turn` 时会跳过正在生成的回复，取最近已完成轮次。若尚无已完成轮次，或指定轮次未完成、超出历史范围，命令返回 1，不创建会话。轮次号为 `0` 等无效参数时返回 2。

表格与 JSON 返回 `session_id`、`parent_session_id`、`forked_from_turn` 和脱敏后的 `title`。默认沿用父会话标题，显式标题不能为空、包含控制字符或超过 128 个 UTF-8 字节。分叉不会继承运行中的任务、审批或工作树。

#### 检索会话与管理标签

```sh
flint sessions tag chat-1 --add release "needs review" --remove draft
flint sessions list --tag release --json
flint sessions search "build failure" --workspace . --tag release --limit 5
flint sessions search "构建失败" --archived --json
flint sessions tag chat-1 --json
flint sessions tag chat-1 --clear
```

`list` 和 `search` 默认仅查活跃会话，加 `--archived` 仅查归档。两者都接受数字工作区 ID。检索时还可使用指向已登记根目录的相对或绝对路径。子目录必须单独登记为工作区根目录。省略 `--workspace` 可跨工作区检索。指定的会话、工作区或路径不存在时返回 4。

在 Shell 中用引号包住含空格的查询。FTS5 按字面短语检索，最后一个词按前缀匹配。输入中的引号和运算符不会改变检索语法。查询至少包含一个汉字、字母或数字，最多 256 个 UTF-8 字节。检索条数范围为 1–100，默认 20 条。同一会话的标题和多个轮次可以分别命中。

表格围绕首次命中位置截取较长的片段。可用 `--json` 查看更多上下文。两种格式都会去掉片段中的高亮控制符并合并连续空白。字符偏移以原始标题或消息为准。

检索加 `--json` 返回 `ok`、`results` 和 `truncated`。每条结果含 `session_id`、`workspace_id`（可为 null）、`title`、`tags`、`snippet`、`turn_no`（0 表示标题）、`match_offset`（字符偏移）、`updated_at_ms`（最近事件的 Unix 毫秒时间，无事件时为 null）、`pinned` 和 `archived`。无命中时返回空数组，退出码为 0。后台服务在活跃与归档会话中合计最多返回 100 条命中，CLI 先按归档状态筛选，再应用条数限制。命中达到 100 条或条数限制截断了结果时，`truncated` 为 true。可用更具体的查询、工作区或标签缩小范围。

省略编辑选项时，`tag` 显示现有标签。`--add` 和 `--remove` 均可重复使用，也可一次给出多个值。标签忽略大小写，连续空白会合并。每个会话最多保留 8 个不同标签，每个最多 24 个字符。空标签、敏感内容、不可见字符、冲突的增删操作和无效查询均返回 2。

添加已有标签或移除不存在的标签均返回 0。若增删后标签未变，CLI 会跳过写入，并在文本模式下提示。显式指定 `--clear` 也会清除隐藏的标签。CLI 在一次请求中写入完整列表，请避免同时编辑同一会话的标签。标签命令的 JSON 包含 `ok`、`session_id` 和操作后的 `tags` 数组。

两个导出命令都要求本地后台服务正在运行且会话空闲。导出时不会连接模型厂商。后台服务会将文本与已配置的密钥比对，CLI 会遮盖含有可识别凭据或私密路径的字段。分享前请检查文本，尤其是选择导出的工具摘要和已记录的思考内容。

使用 `sessions export` 时，加上 `--output FILE` 可将会话记录保存到文件。CLI 先在目标目录写入临时文件，写完后才会在目标路径显示完整文件。覆盖已有普通文件需要 `--force`。请使用本地路径，Windows 下不接受 UNC 路径。旧命令 `export` 默认覆盖已有文件并包含工具摘要。

例如，在可写的私有目录运行 `flint sessions export chat-1 --format json --output conversation.json`。若文件已存在，可改用新文件名。即使指定 `--force`，目标也不能是目录或符号链接。[桌面导出窗口](USER_GUIDE.md#导出会话)提供 Markdown 和纯文本两种格式。

### 工作树与项目记忆

除 `memory remove` 输出删除确认信息外，以下命令默认输出表格。加 `--json` 后，命令成功时会向标准输出写入一个 JSON 对象。所有 `memory` 命令、`worktrees list`、`worktrees create` 和 `worktrees prune` 的 `--workspace` 均接受 `flint workspaces` 中的数字 ID 或指向已登记根目录的相对或绝对路径，例如在项目根目录使用 `--workspace .`。仅省略该选项时才从当前目录向上查找最近的已登记工作区。路径不存在或未匹配时退出码为 4。

| 命令 | 结果 |
| --- | --- |
| `flint worktrees list [--workspace ID\|PATH] [--json]` | `worktrees[]` 各项包含受管工作树的 `worktree_id`、分支 `branch`、活跃状态 `active` 和合入本地默认分支的预检状态 `merge_check`。`stats` 包含当前提交 `head`、脏文件数 `dirty_files`、增删行数 `insertions` 和 `deletions`、领先与落后提交数 `ahead` 和 `behind`。无法统计时 `stats` 为 `null`。 |
| `flint worktrees create [--workspace ID\|PATH] [--base BRANCH] [--title TITLE] [--json]` | 从本地分支创建带独立工作树的会话，省略 `--base` 时使用本地默认分支。返回 `session_id`、`workspace_id`、短分支名 `branch` 和 `base_commit`。 |
| `flint worktrees preflight <WORKTREE_ID> [--json]` | 只读预检，返回目标分支 `target_branch`、目标提交 `target_head`、合入状态 `merge_check` 和冲突文件的精确相对路径 `conflicts`。 |
| `flint worktrees merge <WORKTREE_ID> [--workspace ID\|PATH] [--strategy merge\|squash] [--apply] [--json]` | 预览合入本地默认分支的结果，只有 `--apply` 才授权合入。默认策略为 `merge`。 |
| `flint worktrees prune [--workspace ID\|PATH] [--apply] [--json]` | 默认预览全部候选项 `candidates` 及受保护原因。仅 `--apply` 申请清理。`pruned` 数组列出已确认回收的工作树分支名。 |
| `flint memory list [--workspace ID\|PATH] [--json]` | 包含已停用条目。`memories[]` 仅含 `id`、脱敏标题 `title`、置顶状态 `pinned` 和启用状态 `enabled`。表格最多显示标题前 48 个 Unicode 字符，JSON 保留完整脱敏标题。两种格式均不输出正文。列表为空时返回 0，表格仅显示表头，JSON 中的 `memories` 为空数组。 |
| `flint memory add <TITLE> --content <TEXT> [--pinned] [--disabled] [--workspace ID\|PATH] [--json]` | 新增记忆，默认启用且不置顶。JSON 包含 `workspace_id` 和单条 `memory`，字段与列表条目相同。 |
| `flint memory pin\|unpin <ID> [--workspace ID\|PATH] [--json]` | 仅置顶或取消置顶，返回与 `add` 相同的摘要。 |
| `flint memory enable\|disable <ID> [--workspace ID\|PATH] [--json]` | 控制项目上下文是否引用这条记忆，停用后保留条目。返回与 `add` 相同的摘要。 |
| `flint memory remove <ID> [--workspace ID\|PATH] [--json]` | **立即删除，不再提示。** JSON 包含 `workspace_id` 和 `removed_id`。 |

例如，运行 `flint memory add "Tests" --content "Run cargo test before merging" --pinned --json`，后续操作使用返回的 `memory.id`。标题和正文均须包含非空白文本，上限分别为 96 和 2048 个 Unicode 字符，空白字符也计入长度。两项参数都不能以 `--` 开头。每个工作区最多保存 32 条记忆。Shell 历史记录和进程列表可能记录命令行参数，请勿在 `--content` 中填写敏感信息。

记忆命令的结果和错误信息均不输出正文。记忆 ID 为 1 到 4294967295 的十进制整数，不能带正负号或前导零。参数无效返回 2。记忆或工作区不存在返回 4，更新状态期间记忆被删除也返回 4。保存被拒绝（如包含敏感信息或条目已满）返回 1。后台服务对记忆脱敏时，Flint 会拒绝改写该条目的状态，以免覆盖原文。失败时标准输出为空，错误信息写入标准错误。

从列表复制 `worktree_id` 即可在任意目录预检，例如 `flint worktrees preflight 1:chat-2:edit --json`。ID 依次标识工作区、会话和轮次。工作树尚未绑定首轮、会话已删除或轮次 ID 需脱敏时，列表中的 ID 为 `null`。列表和预检表格最多显示目标分支的前 48 个字符，JSON 保留完整脱敏分支名 `target_branch` 和完整目标提交 ID `target_head`。

预检将任务工作树中已暂存、未暂存及未被忽略的未跟踪文件纳入计算，目标为本地分支已提交的版本，不含主工作区的未提交修改。增删行数（`+N -M`）从合并基点算起，领先和落后只统计提交。即使发现冲突，预检完成也返回 0。脚本应读取 `merge_check` 的 `Clean`、`Conflicts` 或 `Unavailable` 状态。预检通过不会授权合并。

先运行 `flint worktrees create --workspace . --base topic --title "Fix tests"`。返回的 `session_id` 可立即用于 `flint send`。后台服务先创建工作树，随后如改名或查询分支失败，请用错误信息中的会话 ID 核对结果再决定是否重试。任务完成后，从 `flint worktrees list` 复制 `worktree_id`。`merge` 显式指定的 `--workspace` 必须与 ID 中的工作区一致。创建时的起始分支不会改变合入目标。

```sh
flint worktrees merge 1:chat-2:edit --json
flint git commit chat-2 edit --message "Fix tests" --approve
flint worktrees merge 1:chat-2:edit --strategy squash --json
flint worktrees merge 1:chat-2:edit --strategy squash --apply --json
```

省略 `--apply` 时，`merge` 仅执行只读预检，不创建审批。JSON 在预检字段之外还包含 `dry_run`、`strategy`、`file_count`、`stats` 和 `head`。源提交为 `stats.head`，合入后的目标提交为 `head`，预览时后者为 `null`。合入前请先提交任务工作树的改动，并保持主工作区干净。

**传入 `--apply` 即授权本次合入，不再询问。** CLI 重新预检并指定两端提交，向标准错误披露提案，在同一连接上仅审批一次。若提案中的目标分支名或路径会被遮盖或缩短，CLI 会在申请审批前停止。后台服务在更新目标分支前核验并锁定两端引用。`merge` 创建双亲合并提交，`squash` 压缩为一次单亲提交，两者都保留任务分支与工作树。

传入 `--apply` 后，遇到冲突、任务工作树或主工作区有未提交改动、审批被拒或引用失效时返回 1。连接中断返回 3。以上失败情况下，即使传入 `--json`，标准输出也为空。若结果未确认，请先核对目标分支再决定是否重试。

先运行 `flint worktrees prune --workspace 1` 只读预览（`dry_run: true`）。**传入 `--apply` 即授权回收，脚本和交互终端均不再询问。** CLI 重新预览，向标准错误逐棵披露 `Eligible` 项并在同一后台连接上分别批准。后台服务会复核清理条件，保留分支和提交。`Active`、`Dirty`、`Incomplete`、`Locked` 和 `Unverified` 项均跳过。

审批被拒绝或结果未确认时停止整批操作。拒绝返回 1，连接中断返回 3。CLI 向标准错误报告已确认的回收数量，标准输出不写入部分 JSON。此前已完成的清理仍然生效，重试前请重新预览。

### 插件

用 `flint plugins --help` 查看简明帮助。在项目根目录执行下列命令，或用 `--workspace PATH` 指定已有的本地目录。默认使用当前目录。插件命令无需启动后台服务或登记工作区。

```sh
flint plugins init style
flint plugins list
flint plugins list --json
flint plugins disable style
flint plugins enable style
flint plugins reset style
```

| 命令 | 说明 |
| --- | --- |
| `flint plugins list [--workspace PATH] [--json]` | 查看工作区和全局插件，包括已停用的插件包及被拒绝文件的诊断。 |
| `flint plugins enable ID [--workspace PATH] [--json]` | 按目录 ID 保存明确的启用偏好。 |
| `flint plugins disable ID [--workspace PATH] [--json]` | 保存停用偏好，保留原文件。 |
| `flint plugins reset ID [--workspace PATH] [--json]` | 移除个人覆盖，恢复清单默认值，包括 `"disabled": true`。 |
| `flint plugins init NAME [--scope workspace\|global] [--workspace PATH] [--force]` | 默认创建工作区插件，使用 `--scope global` 安装到 Flint 私有目录。 |

目录名就是 ID。工作区副本会整体遮蔽同名全局副本，即使已停用或损坏。表格显示生效状态及其来源（`default` 或 `override`）。`list --json` 输出一个包含 `plugins` 和 `diagnostics` 的对象。每行包括 `id`、`scope`、`enabled`、`enabled_override`（默认值为 `null`）和 `shadows_global`。`skills` 与 `rules` 统计 Markdown 文件数，`hooks` 与 `mcp` 表示配置文件是否存在（0 或 1）。诊断中列出被拒绝的路径和原因。

开关保存在私有 `config.json` 中，按 ID **跨工作区生效**。工作区用于选择要检查的副本。修改成功时，文本显示生效范围和遮蔽关系，`--json` 返回更新后的一行。ID 不存在或不可用时返回 4，保留原偏好。执行 `init --scope global` 时，可传入 `--workspace PATH` 检查该工作区是否有同名副本遮蔽新插件。

`NAME` 限 1–64 个 ASCII 字母、数字、短横线或下划线，不能以短横线开头或使用保留设备名。插件位于项目下的 `.flint/plugins/NAME` 或私有目录下的 `plugins/NAME`（Windows 为 `%LOCALAPPDATA%/Flint`，Unix 为 `~/.flint`）。目录已存在时必须显式传入 `--force`，仅覆盖 `plugin.json`、`rules/style.md`、`skills/sample/SKILL.md` 和 `hooks.json`。即使传入 `--force` 也会拒绝符号链接目录。

`plugins/`、`rules/` 和 `skills/` 每个目录最多容纳 128 个条目，隐藏文件也计入。达到上限后，仍可用 `--force` 替换已有模板。

试用示例时，可修改 `rules/style.md` 中的 Python 缩进规则，或调整 `skills/sample/SKILL.md` 中的审查步骤。运行 `flint plugins list`，确认插件已启用，规则和技能各一项。审阅 Markdown 后，在下一轮请模型写一个简短的 Python 函数或做一次示例审查。

示例钩子默认关闭。启用插件不会授予钩子信任或注册 MCP 服务。按[钩子授信步骤](HOOKS.md#授信工作区或插件)审阅命令和参数，再在私有 `hooks.json` 中填入可执行文件、文件参数和最终配置的 BLAKE3 小写摘要。生成的 `_comment` 会给出当前作用域对应的配置键。文件变化后请重新审阅再授信。

### 发送、流式订阅与计量

| 命令 | 说明 |
| --- | --- |
| `flint send <SESSION> [--planner\|--cli] [--full-auto\|--mode MODE] [--detach] [--text]` | 从标准输入（`stdin`）读取提示词并发送任务 |
| `flint history <SESSION> [--before N]` | 分页查看历史轮次 |
| `flint events <SESSION> [--after N] [--follow]` | 读取一页 JSON，加 `--follow` 后每行输出一个事件 |
| `flint terminal <SESSION> <TURN_ID> [--follow]` | 读取或持续查看托管终端输出 |
| `flint usage [--days N] [--json]` | 汇总本地会话、消息、请求、Token 和费用。别名 `flint stats` 接受相同选项。 |
| `flint usage <SESSION>` | 查看会话累计 Token 与费用汇总。需要后台服务运行。 |
| `flint cancel <SESSION> <TASK_ID>` | 请求停止指定任务 |

执行方式与权限分别选择。

- `--planner` 使用已配置的编排模型。工作区会话允许编辑时，编排模型可以向执行模型派发任务。默认使用执行模型。两种方式都遵守会话权限。
- `--cli` 要求已在 Windows 桌面会话中选择[登记过的适配器](../../crates/cli-host/README.md)。此选项与 `--planner` 和模式参数互斥。每次启动均需审批，使用工作树的适配器还要单独审批工作树准备操作。
- `--mode` 仅作用于本轮模型请求。与会话已保存的模式冲突时请求会被拒绝。无工作区时始终只读。

| 模式 | 作用 |
| --- | --- |
| `ask` | 禁止内置编辑。经单次审批仍可执行[工作区命令](SECURITY.md#工作区命令)。 |
| `plan` | 编辑前需要批准计划中的文件范围 |
| `sandbox-auto` | 工作区未设模式时的默认策略。普通编辑需要快照，敏感操作请求审批。 |
| `full-auto` | 符合条件的操作可免去重复确认，包括删除。可简写为 `--full-auto`。 |

使用 `--text` 时，回复正文写入标准输出，进度和审批提示写入标准错误。`--detach` 返回含 `session_id`、`task_id`、`after` 的 JSON 回执，与 `--text` 合用时回执写入标准错误。提交后按 `Ctrl+C` 断开跟随，任务仍继续执行。需要取消时用 `flint cancel`。

若未确认提交结果，先核对事件再决定是否重发。用 `flint events SESSION --after N --follow` 从已读的最后一个序号继续订阅。审批时请使用同一待处理事件中的任务和请求 ID。

#### 用量汇总

`flint usage` 和 `flint stats` 默认统计全部历史记录，包含空会话。为 `--days N` 指定正整数后，只统计最近 N × 24 小时内开始的轮次及其所属会话，排除开始时间缺失或在未来的轮次。

用户和助手的每条非空消息各计一次。每个请求只计最新的用量快照。任一请求缺少某类 Token 计数时，JSON 中该类合计为 `null`。

`costs.known` 按原币种汇总费用，分别列出上报金额和估算金额。金额为十进制字符串，费用为零的组显示 `"0"`。CLI 只显示由三个 ASCII 字母组成的币种代码，其余标签均会遮盖。缺少金额的请求单独计入 `costs.unknown_pricing_requests`。

`--days` 和 `--json` 仅用于汇总报告。查看单个会话时，直接运行 `flint usage chat-1`，不加汇总选项。与桌面端比较时，请核对[每日预算的统计时段](PROTOCOLS.md#预算提醒)。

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

> `flint git` 下的写操作与 MCP 登记均先向 `stderr` 披露真实目标与影响，默认拒绝。仅显式传入 `--approve` 才会执行。丢弃工作树时单用 `--confirm` 不足以授权。独立的 `worktrees merge` 和 `worktrees prune` 命令使用 `--apply` 授权。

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
| `1` | 体检发现错误、`doctor --strict` 发现警告、命令运行出错，或同步任务失败、取消或超出预算 |
| `2` | 参数或选项组合错误 |
| `3` | 后台服务不可达或连接中断 |
| `4` | 指定的会话、工作区、记忆条目、插件或本地历史库不可用 |
