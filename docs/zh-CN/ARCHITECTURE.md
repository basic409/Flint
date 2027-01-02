# Flint 架构说明

[首页](../../README.zh-CN.md) · [English](../ARCHITECTURE.md) · **简体中文**

[系统拓扑](#系统拓扑) · [模块](#模块) · [路由](#跨引擎路由) · [请求流程](#请求流程) · [钩子](#钩子与插件) · [恢复](#存储与恢复) · [验证](#验证)

默认情况下，Flutter 桌面端与 `flint` CLI 共用当前用户的 Rust 后台服务。客户端展示历史并接收输入，后台服务调度任务并执行权限检查。

## 系统拓扑

```mermaid
flowchart TB
  subgraph Clients["客户端"]
    direction LR
    UI["<b>Flutter 桌面端</b><br/>Windows x64<br/>Linux · macOS（开发版）"]
    CLI["<b>flint CLI</b><br/>Win · Linux · macOS"]
  end

  Daemon["<b>flint-daemon</b><br/>会话 · 调度 · 审批 · 恢复"]

  subgraph CoreLayer["后端模块"]
    direction LR
    Storage["<b>flint-storage</b><br/>SQLite WAL · FTS5 · 大对象"]
    Creds["<b>系统凭据保护</b><br/>DPAPI · Keychain · Secret Service"]
    Core["<b>flint-core</b><br/>厂商 API · 工具 · MCP · 权限"]
    Host["<b>flint-cli-host</b><br/>ConPTY · POSIX PTY"]
  end

  Repo["<b>工作区 / Git Worktree</b><br/>快照 · Diff · 撤销"]

  UI <-->|"本地 IPC 或经端口转发的环回 TCP"| Daemon
  CLI <-->|"本地 IPC"| Daemon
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

桌面端可启动随附的后台服务，CLI 的会话命令需要连接已运行的后台服务。Windows 命名管道限制为当前用户 SID。Linux 和 macOS 使用私有目录（权限 `0700`）内的 Unix 域套接字 `~/.flint/history.sock`（权限 `0600`）。运行 `flint-daemon desktop-serve` 启动本地服务时不会监听 TCP 端口。

[桌面端传输层](../../apps/desktop/lib/ipc/daemon_transport.dart)也可以通过环回 TCP 端口连接[远端后台服务](USER_GUIDE.md#远端连接)。用户需自行建立隧道。每个工作台同时只连接一个后台服务，重连时客户端会重试只读的会话列表查询。未确认的写入操作需由用户核实。

## 模块

| 源码 | 职责 |
| --- | --- |
| [协议](../../crates/protocol) | IPC 消息、事件与 Dart 绑定生成器 |
| [存储](../../crates/storage) | SQLite 历史、FTS5 检索、大对象、快照和用量记录 |
| [核心](../../crates/core) | 厂商协议、计费、工作区工具、MCP 客户端、权限规则和完成检查 |
| [CLI 托管](../../crates/cli-host) | 使用 ConPTY 和 POSIX PTY 管理进程，限制输出缓冲大小 |
| [后台服务](../../crates/daemon) | 会话、调度、审批、工作树、凭据访问、本地 IPC 和 Windows 更新 |
| [命令行](../../crates/cli) | 命令解析、服务请求、流式订阅和导出 |
| [桌面端](../../apps/desktop) | Flutter 界面、本地客户端、Windows 系统集成及 [Linux GTK 和 macOS AppKit Runner](CROSS_PLATFORM_BUILD.md) |

## 跨引擎路由

后台服务可直接使用单个引擎，也可以为规划和执行分别选择引擎。[路由测试](../../crates/daemon/tests/byok/desktop/matrix.rs)覆盖以下四种组合。

| 规划 | 执行 | 调用方式 |
| --- | --- | --- |
| API | API | 后台服务分别调用两个角色配置的厂商接口。 |
| API | CLI | API 规划模型将限定范围的子任务委派给经审批的本地进程。 |
| CLI | API | 本地规划引擎提出委派请求，后台服务调用执行模型并将报告交回规划引擎。 |
| CLI | CLI | 每个本地角色步骤都单独审批并启动进程，包括复核步骤。 |

委派需要绑定工作区，并选择允许委派的模式。规划引擎可勘察项目并复核结果。执行引擎用内置工具编辑文件时，后台服务会核对委派的路径和本轮权限策略。

直接选择本地 CLI 时，Flint 使用只读问答模式。编排时，[CLI 适配器](../../crates/daemon/src/byok/host/cli/routed.rs)只从完整的最终回复中接受工具调用提议，且限于提供给该角色的工具。CLI 事件不能授权操作。程序本身仍以后台服务账户的系统权限运行。

[摘要引擎](../../crates/daemon/src/byok/host/summary.rs)有独立的路由。启用自动压缩并指定 CLI 作为摘要引擎后，Flint 可在任务进行期间请求批准启动该 CLI 生成摘要。若审批被拒或 CLI 运行失败，Flint 会保留原文和之前的进度。单独执行上下文压缩需要 API 路由。

## 请求流程

1. 桌面端[输入框](../../apps/desktop/lib/ui/composer_menu.dart)统一提供斜杠命令、提示模板和本地技能。用 `@` 选中文件或目录会把相对路径加入消息，内置工具读取目标时仍需通过权限检查。
2. [请求分发逻辑](../../crates/daemon/src/desktop.rs)核对会话、所选引擎与保存的权限策略。生成回复和手动压缩上下文共用并发名额，每个会话同时只能执行一项，整个后台服务最多同时执行四项。未绑定工作区的对话只读。
3. 在模型轮次中，后台服务为所选 [API 厂商](PROTOCOLS.md)或 CLI 角色组装上下文。当前会话目标和验收清单优先于旧摘要。工作区会话使用 API 模型或编排时，Flint 会在空间允许的范围内加入已启用的[项目记忆](../../crates/core/src/memory.rs)。[工作台](../../crates/daemon/src/desktop/workbench.rs)只解析当前消息开头的 `/skill:` 调用，技能仅对本轮生效。这些输入都不授予权限。
4. [权限检查](../../crates/core/src/permission.rs)核对实际操作和解析后的目标。内置工具在 Git 仓库中编辑时使用独立的任务工作树。仓库边界无效时会阻止直接编辑，例如选中仓库内的子目录。独立的非 Git 目录则在原地修改。内置编辑工具会在写入前记录文件状态。详见[审批与撤销边界](SECURITY.md)。
5. 客户端按序号订阅输出、工具、计划、审批和用量事件，断线后可从游标续读。修改请求未收到确认时，先检查事件流再决定是否重发。托管终端保留最后 5,000,000 字节，读取时会报告丢失的区间。

[只读合并预检](../../crates/daemon/src/worktree/preview.rs)使用临时 Git 环境，将包含待提交变更的任务工作树与本地目标分支的已提交版本比较。预检不计入主工作树中未提交的改动。即使未发现冲突，合并仍需单独审批。

## 钩子与插件

在使用 API 模型或编排的桌面端工作区会话中，后台服务在每轮开始时确定本轮的[生命周期钩子](HOOKS.md)。`SessionStart` 仅适用于会话首轮。模型调用前后分别触发 `PreInvocation` 和 `PostInvocation`。`PreToolUse` 可在内置检查前请求复核或修改参数，`PostToolUse` 可过滤工具结果。模型提出最终答复后，宿主验证前触发 `Stop`。

[插件包](HOOKS.md#打包插件)可以提供规则、技能文档和钩子。工作区插件会整体覆盖目录 ID 相同的全局插件。用户对该 ID 的启用设置跨工作区生效。钩子命令需要[单独授信](HOOKS.md#授信工作区或插件)。对插件包中的 MCP 配置，Flint 仅标记文件是否存在。

## 存储与恢复

SQLite 使用 WAL 模式，保存会话历史、事件、检查点、快照引用和费用记录。较大的工具结果和 Diff 可按 BLAKE3 摘要单独存放。查询最近历史时可先读取摘要，按需加载大对象。

[FTS5 索引](../../crates/storage/src/history/search.rs)覆盖桌面会话标题、用户消息、助手回复和摘要，由 SQLite 触发器维护。检索时按字面短语匹配，再关联会话目录，按工作区、标签和置顶状态筛选。

[单文件恢复](../../crates/daemon/src/desktop/snapshots.rs)在预览和恢复时都会重新打开记录中的工作树。任务工作树缺失时无法在该处恢复。任务分支已有新提交时，需改用 Git 撤回变更。恢复前会先保存文件的当前状态，包括文件不存在的情况，因此恢复操作本身也可以撤销。

Windows 上关闭到托盘时，后台服务继续运行。Linux 和 macOS 关闭主窗口时会请求完全退出。使用内置本机连接时，Flint 在停止活跃任务前会请求确认。后台服务关闭时会回收任务并执行 SQLite WAL 检查点操作。关闭仅查看历史的窗口时，后台服务继续运行。通过隧道连接时，退出桌面端不会停止远端后台服务。

重启后需要复核中断的工作和待审批项，继续前先检查[历史](CLI.md#发送流式订阅与计量)与[变更](CLI.md#审批变更审查与回滚)。[备份](USER_GUIDE.md#更新与备份)时要将数据库和大对象一起保存。

## 验证

在仓库根目录执行适用的[贡献者检查](../../CONTRIBUTING.md#verification-commands)。协议变更后重新生成桌面绑定并审查差异。

[性能检查](../../benches/perf-gate.zh-CN.md)在模拟负载下检查正确性和耗时。HeavyDB 对 `recent_50` 和 `session_page` 分别设置 8,333 µs 的默认 P99 上限。冷启动重开数据库和预算汇总的 P99 上限各为 50 ms。PTY 捕获的默认门槛为每秒至少 10,000 行。这些数值是测试阈值。检查范围不含桌面渲染和厂商响应延迟。
