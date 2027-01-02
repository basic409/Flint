# Flint 架构说明

[首页](../../README.zh-CN.md) · [English](../ARCHITECTURE.md) · **简体中文**

[系统拓扑](#系统拓扑) · [模块](#模块) · [请求流程](#请求流程) · [恢复](#存储与恢复) · [验证](#验证)

Flutter 桌面端与 `flint` CLI 共用当前用户的 Rust 后台服务。客户端展示历史并接收输入，后台服务调度任务并执行权限检查。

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
    Storage["<b>flint-storage</b><br/>SQLite WAL · FTS5 · Blob"]
    Creds["<b>系统凭据保护</b><br/>DPAPI · Keychain · Secret Service"]
    Core["<b>flint-core</b><br/>BYOK · 工具 · MCP · 权限"]
    Host["<b>flint-cli-host</b><br/>ConPTY · POSIX PTY"]
  end

  Repo["<b>工作区 / Git Worktree</b><br/>快照 · Diff · 撤销"]

  UI <-->|"本地 IPC"| Daemon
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

## 请求流程

1. 启动桌面应用或运行 `flint-daemon desktop-serve`。桌面端优先连接本地服务，必要时启动同目录的后台服务。Windows 命名管道限制为当前用户 SID。Linux 和 macOS 上，桌面端与 CLI 共用私有目录（权限 `0700`）内的 Unix 域套接字 `~/.flint/history.sock`（权限 `0600`）。这些客户端连接无需监听 TCP 端口。
2. [请求分发逻辑](../../crates/daemon/src/desktop.rs)核对会话、所选引擎与保存的权限策略。每个会话同时只能生成一个回复，跨会话最多同时生成四个。未绑定工作区的对话只读。
3. 后台服务解析启用的模型和凭据，组装上下文并调用[配置的厂商](PROTOCOLS.md)。双模型编排时，编排模型明确委派文件范围。执行模型受本轮权限与委派范围共同约束。
4. [权限检查](../../crates/core/src/permission.rs)核对操作和解析后的目标。内置工具在 Git 仓库中编辑时使用独立工作树。仓库边界无效时会阻止直接编辑，例如选中仓库内的子目录。独立的非 Git 目录则在原地修改。详见[审批与撤销边界](SECURITY.md)。
5. 客户端按序号订阅输出、工具、计划、审批和用量事件，断线后可从游标续读。修改请求未收到确认时，先检查事件流再决定是否重发。托管终端保留最后 5,000,000 字节，读取时会报告丢失的区间。

## 存储与恢复

SQLite 使用 WAL 模式，保存会话历史、事件、检查点、快照引用和费用记录。较大的工具结果和 Diff 可按 BLAKE3 摘要单独存放。查询最近历史时可先读取摘要，按需加载大对象。

Windows 启用关闭到托盘后，关闭窗口会保留后台服务。Linux 和 macOS 关闭主窗口时会请求完全退出。关闭仅查看历史记录的窗口会保留后台服务。完全退出前，Flint 会检查活跃任务，并在停止这些任务前请求确认。后台服务会在退出前回收任务并执行 SQLite WAL 检查点操作。

重启后需要复核中断的工作和待审批项，继续前先检查[历史](CLI.md#发送流式订阅与计量)与[变更](CLI.md#审批变更审查与回滚)。[备份](USER_GUIDE.md#更新与备份)时要将数据库和大对象一起保存。

## 验证

在仓库根目录执行适用的[贡献者检查](../../CONTRIBUTING.md#verification-commands)。协议变更后重新生成桌面绑定并审查差异。涉及存储或进程托管改动时，运行[性能检查](../../benches/perf-gate.zh-CN.md)，记录正确性与计时结果。
