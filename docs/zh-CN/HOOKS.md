# Flint 生命周期钩子

[English](../HOOKS.md) &nbsp;|&nbsp; **简体中文**

钩子可用于请求人工复核、过滤工具结果或为模型请求补充上下文。桌面端 BYOK 工作区对话支持六个采用 Antigravity 范式的事件。普通对话、CLI 会话、后台摘要和宿主验证程序不经过这条循环。

## 配置命令

将示例保存到 Flint 私有数据目录下的 `hooks.json`。Windows 默认目录为 `%LOCALAPPDATA%/Flint`，Unix 为 `~/.flint`。将两处路径占位符替换为项目外同一个已审核的可执行文件路径。填入该文件的小写 BLAKE3 摘要，核对参数后再将 `enabled` 改为 `true`。全局钩子适用于所有工作区。

```json
{
  "trustedFiles": {
    "<absolute-executable-path>": "<executable-blake3>"
  },
  "hooks": {
    "PreToolUse": [
      {
        "name": "review-writes",
        "enabled": false,
        "matcher": "^(write_file|create_file|apply_patch)$",
        "handlers": [
          {
            "type": "command",
            "command": "<absolute-executable-path>",
            "args": ["review"],
            "timeout": 10
          }
        ]
      }
    ]
  }
}
```

每个事件对应一组按数组顺序执行的命名钩子。钩子和插件名称由 1–64 个 ASCII 字母、数字、下划线或连字符组成。只有显式设置 `enabled: true` 的组才会运行。可以直接在组内写一条命令，也可以在 `handlers` 中写多条命令，字段名也可用 `hooks`。设置了 `enabled: false` 的子项会跳过。最外层的 `hooks` 可省略。

将 `command` 设为单个本地可执行文件的绝对路径。Windows 要求使用 `.exe`。通过 `args` 传入最多 64 个字符串原文。Flint 不做 Shell 展开或程序搜索。为避免隐式导入项目代码，子进程从可执行文件所在目录启动，工作区路径由输入提供。用 `timeout` 指定秒数，或用优先级更高的 `timeoutMs` 指定毫秒数。默认 30 秒，上限 120 秒，同时受本轮截止时间约束。

如果已有配置，启用钩子前请在私有配置中补充 `trustedFiles`。用完全一致的绝对路径登记可执行文件（上限 128 MiB）和每个文件参数（单个上限 4 MiB）。例如，将 Python 解释器设为 `command`，使用 `"args": ["-I", "-S", "<absolute-script-path>"]`，并分别登记解释器和脚本。文件路径须单独作为一个参数。Flint 拒绝相对路径、带路径分隔符的其他参数和可执行文件旁的裸文件名。解释器或脚本变化后需重新审核并更新摘要。

## 打包插件

先在桌面端使用自带密钥（BYOK）的工作区里试一条规则。只需在项目中创建两个 UTF-8 文件，无需准备可执行文件或授权钩子。

1. 把 `{"name":"Format helpers"}` 保存为 `.flint/plugins/format/plugin.json`。
2. 在 `.flint/plugins/format/rules/style.md` 中写一行，例如“Python 示例统一用四个空格缩进。”
3. 在该工作区发起新一轮对话，请模型写一个简短的 Python 函数，检查缩进。要独立确认插件已被发现，可在插件清单中查找 `plugins/format/rules/style.md`。

要让所有工作区都能使用，把同样的文件放到 Flint 私有数据目录的 `plugins/format/` 下。目录名就是插件标识。工作区副本会整体覆盖同名全局插件，即使工作区副本已停用或损坏。只有 `hooks.json` 的旧工作区插件仍可作为纯钩子插件使用。

清单只写空对象 `{}` 也有效。省略 `name` 时用目录名作为显示名。显示名不能全为空白，也不能包含路径分隔符、冒号或控制字符。可选字段 `description`、`version`、`author`、`homepage` 和 `repository` 都是字符串。发布时若要默认停用插件，可设置 `"disabled": true`。元数据不能指定文件路径。每个 JSON 文件不得超过 64 KiB。

| 清单旁的文件 | 作用 |
| --- | --- |
| `rules/*.md` | 将顶层 Markdown 规则加入工作区的模型上下文。 |
| `skills/<skill>/SKILL.md` | 将技能说明加入同一上下文。 |
| `hooks.json` | 需要针对当前工作区和插件来源单独授权，步骤见下文。 |
| `mcp_config.json` | 只标记文件存在。请在 Flint 中单独注册和授权服务器。 |

打开工作区前请审阅 Markdown。启用的文档可能发送给所选模型。Flint 会标明来源，跳过不安全的链接、无效的 UTF-8 文本和未通过出站过滤的文档。文档不授予任何权限。每个目录最多放 128 项，每次扫描最多检查 512 个规则和技能候选项。上下文按插件标识排序，每个插件先规则后技能，最多 128 份文档，合计不超过 64 KiB。

### 保存个人开关

宿主可以直接查询插件和修改设置，无需手动编辑文件。私有数据目录和工作区都使用本地绝对路径。

```rust
use flint_core::plugins;

let report = plugins::inventory(store, Some(workspace))?;
plugins::set_enabled(store, "format", false)?; // 停用
plugins::set_enabled(store, "format", true)?;  // 启用
plugins::set_enabled(store, "format", None)?;  // 恢复清单默认值
```

工作区参数传 `None` 时只查看全局插件。`report.plugins` 中每一项都提供来源目录、作用域、覆盖状态、实际启用状态、个人选择以及组件列表或文件存在标记。查看 `report.diagnostics` 可找到被拒绝的路径和原因。守护进程提供 `ExecutionWorker::plugin_inventory` 和 `ExecutionWorker::set_plugin_enabled`。

个人选择保存在私有 `config.json` 中，对所有工作区的同名插件生效，更新和重装后仍然保留。停用的插件仍会列出，新一轮对话会跳过其文档和命令。启用插件不会授予任何权限。私有设置损坏时，Flint 会停止加载插件，保留原文件。

## 授信工作区或插件

仓库无法自行授信。请审阅完整配置及其调用的代码。在私有配置中加入与 `trustedFiles` 同级的 `trustedWorkspaces`。项目路径与规范化后的目录必须完全一致。为每份获准的文件填入原始字节的 BLAKE3 小写摘要，例如可用 `b3sum .flint/hooks.json` 计算。文件变化后需重新审核。请将可执行文件、脚本和依赖放在可编辑项目以外的受信安装目录。Flint 校验入口程序和显式文件参数，无法追踪程序自行导入的模块或读取的其他文件。

```json
{
  "trustedFiles": {
    "<absolute-interpreter-path>": "<interpreter-blake3>",
    "<absolute-script-path>": "<script-blake3>"
  },
  "trustedWorkspaces": [
    {
      "path": "<canonical-project-path>",
      "configs": {
        ".flint/hooks.json": "<reviewed-blake3>",
        ".flint/plugins/format/hooks.json": "<reviewed-plugin-blake3>",
        "plugins/lint/hooks.json": "<reviewed-global-plugin-blake3>"
      }
    }
  ]
}
```

Flint 在每轮开始时固定命令。每个事件先执行私有钩子，再执行 `.flint/hooks.json`，最后按授权键的字典序执行已批准的工作区和全局插件钩子。在每个获准的工作区中，全局插件的授权键为 `plugins/<name>/hooks.json`，工作区插件为 `.flint/plugins/<name>/hooks.json`，两者不能共用授权。插件钩子名以 `directory:hook` 区分。

每份配置上限 64 KiB，最多读取 32 条授权，最多启用 64 个处理器。缺少授权或摘要不符的配置会被跳过。每次启动前，Flint 会复核私有配置、相关配置、插件来源与启停状态、可执行文件和文件参数。检查失败时，该处理器按失败处理，进程不会启动。

只有插件命令会收到 `PLUGIN_ROOT`（获准的插件目录）和 `PLUGIN_DATA`（私有数据目录下 `hook-data` 中按项目和插件隔离的目录）。应将插件中的文件视为不可信输入。Flint 检查路径中的链接，拒绝带链接的配置文件和可执行文件。启动前清空继承的环境变量，Windows 仅保留 `SystemRoot`。命令拥有当前用户的操作系统权限。进程管理不隔离文件系统或网络访问。禁止通过钩子运行仓库脚本或绕开工具流程修改文件。

## 读取事件

从标准输入读取一个 UTF-8 JSON 对象，直至 EOF。通用字段为 `conversationId`、`workspacePaths`、`modelName`、`lastUserInput`、`hookEventName` 和 `cwd`。工作区列表包含当前根目录，绑定工具后可能切换到隔离工作树。即使经过过滤，仍应将提示词和工具数据作为敏感信息处理。

| 事件 | 执行时机 | 附加输入 |
| --- | --- | --- |
| `SessionStart` | 工作区会话首轮 | 无 |
| `PreInvocation` | 准备每次模型调用前 | `invocationNum` 从 1 开始。`initialNumSteps` 为本次注入前当前对话的消息条数，不含单独保存的工具记录。 |
| `PostInvocation` | 模型流完成后、分派工具前 | `invocationNum` |
| `PreToolUse` | 校验实际工具调用前 | `toolCall` 包含 `id`、`name` 和 `arguments` |
| `PostToolUse` | 保存工具结果和发送给模型前 | `toolCall`、`toolResult` 和 `error`（成功时为 null，失败时为错误文本） |
| `Stop` | 拟结束回答、宿主验证前 | `executionNum` 从 1 开始，`terminationReason` 为 `completed` 或 `tool_error`，`continuationActive` 表示此前是否强制继续过。 |

工具钩子可在组或处理器上设置 `matcher`，处理器的表达式优先。省略时匹配所有工具。匹配在 ASCII 工具名中区分大小写地搜索，使用 `^` 和 `$` 可匹配完整名称。支持字面量、`.`、分支、分组、字符类、范围、`\d`、`\w`、`?`、`*` 和 `+`。表达式上限 256 字节，分组最多嵌套 16 层。不支持次数区间、环视和反向引用。

## 返回控制结果

向标准输出写入一个 UTF-8 JSON 对象并正常退出。无需变更时返回 `{}`。下面依次演示工具调用前、工具调用后和其余四个事件的返回值。

```json
{"decision":"ask","reason":"Review this path","overwrite":{"path":"notes.txt"}}
```

```json
{"overwriteResult":"[filtered]"}
```

```json
{"injectSteps":[{"systemMessage":"Keep the review short."},{"userMessage":"Check tests."},{"errorMessage":"Missing report."}],"terminationBehavior":""}
```

- `PreToolUse` 接受 `decision`、`reason` 和 `overwrite`。采用约束最强的决策，优先级依次为 `deny`、`force_ask`、`ask`、`allow`。两种询问模式都要求额外的一次性确认。确认通过或允许调用后，Flint 仍会执行原生检查。参数按顶层字段浅合并，嵌套值整体替换。后续处理器看到更新后的参数。Flint 按最终调用检查工作模式、计划范围、工作区路径、权限和快照要求。
- `PostToolUse` 接受字符串 `overwriteResult`。后续处理器看到替换后的文本。成功标志、快照和验证证据由宿主控制。委派任务只能替换摘要。
- 其余事件接受 `injectSteps` 和 `terminationBehavior`。每一步只带一个字符串字段，可选 `systemMessage`、`userMessage` 或 `errorMessage`。错误文本作为带标签的用户上下文传入。Flint 过滤敏感行，每轮累计裁剪至 8,192 个字符，每次响应最多 32 步。注入信息作用于本轮后续请求。空行为保持原流程。`terminate` 在前置阶段取消执行，或在结束时阻止继续。`force_continue` 请求再执行一次，每轮最多两次。终止优先。验证、取消、截止时间和预算约束始终有效。

## 测试与诊断

标准输入上限 4 MiB，标准输出上限 64 KiB。超时或取消时，Flint 停止 Windows 作业或 Unix 进程组。处理器应让子孙进程留在同一组内。无效配置和响应会产生诊断，不转储输入输出流。工具调用前的处理器失败时拒绝调用。可选字段格式有误时，拒绝或询问决策仍然有效，允许决策失效。工具调用后的处理器失败时遮蔽结果文本。其他畸形响应不注入指令。

使用 `flint_core::hooks::development_guide()` 读取内置 Markdown 开发指南。在临时工作区测试未授权配置、路径改写、拒绝审批、反复请求继续以及卡住的子进程。请勿将诊断写入标准输出。
