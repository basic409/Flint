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

在工作区创建 `.flint/plugins/format/plugin.json`，或在 Flint 私有数据目录创建 `plugins/format/plugin.json`。目录名是插件标识。工作区插件会整体覆盖同名全局插件，即使工作区副本已禁用。原先只有 `hooks.json` 的工作区插件仍可作为纯钩子插件使用。

```json
{
  "name": "格式助手",
  "description": "写入前检查格式",
  "version": "1.0.0",
  "author": "示例团队",
  "homepage": "https://example.org/format",
  "repository": "https://example.org/format/source",
  "disabled": true
}
```

所有字段均可省略。显示名默认为目录名，`disabled` 默认为 false。清单中的文本不参与路径解析。无效清单会被跳过。每份 JSON 文件请控制在 64 KiB 以内。

| 相对于清单的文件位置 | 作用 |
| --- | --- |
| `rules/*.md` | 将该目录下的 Markdown 规则加入工作区模型上下文。 |
| `skills/<skill>/SKILL.md` | 将技能说明加入同一上下文。 |
| `hooks.json` | 需要按下文单独授权。 |
| `mcp_config.json` | 仅记录文件是否存在。Flint 不从此处导入或启动服务器，请在 Flint 中单独注册和授权。 |

使用工作区前请审阅插件中的 Markdown。启用后的文档可能发送给所选模型。Flint 用 `plugins/format/skills/check/SKILL.md` 这样的相对路径标明来源，跳过不安全的链接、非 UTF-8 文本和未通过出站过滤的文档。每个目录最多放 128 项，每次扫描最多检查 512 个规则和技能候选项。上下文按插件目录名排序，每个插件先规则后技能，最多 128 份文档，合计不超过 64 KiB。文档不授予工具权限，也无法豁免审批或写前快照。

### 保存个人开关

将下面的条目合并到 **Flint 私有数据目录** 下的 `config.json`。将 `enabled` 设为 false 即可停用。显式开关优先于插件清单，对各工作区的同名目录生效，更新和重装后仍然保留。

```json
{"plugins":{"format":{"enabled":true}}}
```

宿主可调用 `flint_core::plugins::discover(store, workspace)` 列出插件，调用 `flint_core::plugins::set_enabled(store, "format", true)` 保存选择。写入会保留其他设置，不修改插件包。停用后仍能看到插件，新一轮对话不再加载其说明和命令。启用插件不会补发缺失或失效的授权。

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
