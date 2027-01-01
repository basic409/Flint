# Flint 架构说明

[English](../ARCHITECTURE.md) &nbsp;|&nbsp; **简体中文**

Flint 采用 **「常驻 Rust Daemon + 轻量多端客户端」** 架构。Flutter 桌面端与 `flint` CLI 连接同一个当前用户级本地服务：客户端负责界面与输入，持久化、权限校验、模型执行与工作区修改统一由 `flint-daemon` 管理。

---

## 系统拓扑

```mermaid
flowchart TB
  subgraph Clients["客户端"]
    direction LR
    UI["<b>Flutter 桌面端</b><br/>Windows x64 · Skia"]
    CLI["<b>flint CLI</b><br/>Win · Linux · macOS"]
  end

  Daemon["<b>flint-daemon</b><br/>会话 · 调度 · 审批 · 恢复"]

  subgraph CoreLayer["后端模块"]
    direction LR
    Storage["<b>flint-storage</b><br/>SQLite WAL · FTS5 · Blob"]
    Creds["<b>系统密钥库</b><br/>DPAPI · Keychain · Secret Service"]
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

---

## 核心模块与边界

| 模块 | 职责 | 边界约定 |
| --- | --- | --- |
| `crates/protocol` | IPC 控制帧、事件流定义与 Dart 绑定生成 | 唯一协议源，不手改生成文件 |
| `crates/storage` | SQLite WAL、FTS5 检索、BLAKE3 大对象外置、写前快照与费用账本 | 仅由 Daemon 持有与读写 |
| `crates/core` | BYOK 适配、价目表与计量、工作区工具、MCP 客户端、权限判定、Stop Hook | 与桌面框架解耦 |
| `crates/cli-host` | Windows ConPTY / POSIX PTY 进程托管与有界环形终端缓冲 | 终端输出仅作诊断展示，不作为授权依据 |
| `crates/daemon` | 会话与任务调度、恢复、Git Worktree 管理、系统密钥库、本地 IPC | 独立于窗口存活，持有执行权限 |
| `crates/cli` | 与桌面共用本地 Daemon 的薄命令行客户端 | 不重复实现引擎，不直连数据库 |
| `apps/desktop` | Flutter 桌面客户端与平台托盘壳 | 仅通过本地 IPC 与 Daemon 通信 |

---

## 生命周期与本地 IPC

- 桌面端优先连接本地服务，必要时启动同目录的 `flint-daemon`。Windows 可将窗口隐藏到系统托盘。[Linux 和 macOS](CROSS_PLATFORM_BUILD.md) 关闭窗口时请求完全退出。完全退出前会检查活跃任务，确认后回收任务、刷新 SQLite WAL 检查点再停服。
- **本地传输**：Windows 使用当前用户 SID 限制的 Named Pipe，Linux / macOS 使用私有目录（`0700`）内的 `0600` Unix Domain Socket，不监听网络端口。
- **事件流与断线续传**：客户端通过递增游标订阅思考、工具调用、计划步骤、审批请求、正文与用量增量；重连后从最后确认序号续拉，不会重复触发写操作或审批。
- **托管终端流**：外部进程输出经 5 MB 环形缓冲按固定节拍合并推送，避免大日志阻塞界面或污染主对话上下文。

---

## 存储与恢复

- **持久化**：SQLite（WAL 模式）记录会话、轮次正文、事件日志、任务检查点、快照引用与十进制费用明细。
- **大对象外置**：超过 4 KiB 的工具输出与 Diff 存为 BLAKE3 内容寻址 Blob，展开时按需分页读取。
- **中断恢复**：服务重启或任务中断时自动撤销未决审批，并将脱敏后的计划步骤、变更文件与阶段摘要带入后续轮次。

---

## 安全与执行边界

权限判定（`crates/core/src/permission.rs`）在每次副作用前执行。模型输出、项目文件、工具结果或终端日志均不能自行授予权限。

| 类型 | 覆盖操作 | 约束 |
| --- | --- | --- |
| **只读操作** | 文件读取、目录浏览、代码检索、只读 Git 查询 | 校验真实规范路径，拦截符号链接逃逸与越界遍历 |
| **可逆写入** | 新建与修改工作区文件 | 每轮首次写入前强制保存快照并记录审计。可在该轮变更卡片上点击「撤销」，或在命令行使用 `flint undo`。撤销后如可恢复，仅桌面端提供「恢复更改」按钮。 |
| **敏感 / 外联操作** | 文件删除、受控命令、网页抓取、MCP 调用、Git 推送、外部 CLI | 披露真实目标、参数、影响与风险，单次审批生效 |

- **自主执行（`FullAuto`）**：工作区内免去重复的人工确认，同时保留写前快照、委派文件范围与越界拦截。
- **Git Worktree 隔离**：Git 项目在独立任务分支和 Worktree 中修改代码，不覆盖主目录未提交内容；提交、合并、推送与清理均需显式审批。非 Git 目录明确标注为直接修改。
- **Stop Hook**：任务结束前核对预设检查项，未通过时返回精简诊断进入有界修复。

---

## 凭据管理

各平台使用操作系统原生密钥库，凭据与厂商 ID、协议及规范化端点绑定，服务不可用时直接拒绝、不回退明文：

| 平台 | 凭据后端 |
| --- | --- |
| **Windows** | 当前用户范围 DPAPI |
| **macOS** | 系统 Keychain |
| **Linux** | Secret Service (`libsecret`) |

---

## 相关文档

- [BYOK 协议与计量说明](PROTOCOLS.md)
- [CLI 参考手册](CLI.md)
- [安全策略](../../SECURITY.md)
