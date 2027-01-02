<div align="center">

<img src="apps/desktop/windows/runner/resources/app_icon.svg" alt="Flint" width="96" height="96" />

# Flint

**桌面端与命令行共用会话的 AI 编程工作台**

[English](README.md) &nbsp;|&nbsp; **简体中文**

[![License: MIT](https://img.shields.io/badge/License-MIT-18181B.svg?style=flat-square)](LICENSE)
[![Release](https://img.shields.io/github/v/release/basic409/Flint?include_prereleases&label=Release&color=18181B&style=flat-square)](https://github.com/basic409/Flint/releases)
[![Desktop: Windows x64](https://img.shields.io/badge/Desktop-Windows%20x64-18181B.svg?style=flat-square)](#快速开始)
[![CLI: Win / Linux / macOS](https://img.shields.io/badge/CLI-Win%20%7C%20Linux%20%7C%20macOS-18181B.svg?style=flat-square)](#快速开始)

[快速开始](#快速开始) · [常用快捷键](#常用快捷键) · [文档导航](#文档导航)

</div>

---

Flint 在当前用户下运行 Rust 后台服务（`flint-daemon`）。你可以在 Flutter 桌面端发起任务，在 `flint` 命令行查看变更，两端都能跟进进度。历史记录保存在本机，模型请求会将相关上下文发送给你配置的厂商。

> 本指南对应 `main`。已安装版本可能缺少部分功能，详见[尚未发布的变更](CHANGELOG.md#unreleased)。

## 快速开始

### Windows x64

1. 在[发布页](https://github.com/basic409/Flint/releases)选择 Windows 版本。运行以 `-windows-x64-setup.exe` 结尾的当前用户安装包，可勾选将 `bin` 加入用户 `PATH`。使用便携版时，将以 `-windows-x64.zip` 结尾的压缩包完整解压到可写目录。
2. 启动应用目录里的 `flint.exe`，桌面端会连接随包提供的后台服务。命令行程序位于 `bin\flint.exe`。两种发行方式共用当前用户的数据目录。
3. **自带密钥（BYOK）**。按 `Ctrl+,` 打开设置。在「厂商与密钥」中添加厂商，填写协议、接口地址和密钥。在「模型与费率」中获取或手动填写模型 ID 并启用，再到「编排与路由」选择默认执行模型。
4. 在侧栏添加项目，在该项目下新建会话，试着问「这个项目的测试放在哪里？」打开检查器查看审批请求和变更。
5. 支持更新的版本可在「设置 → 应用更新」检查新版。点「下载更新」并等待 ZIP 通过校验。完成任务和审批后，再点「重启并更新」。详见[更新指南](docs/zh-CN/USER_GUIDE.md#更新与备份)。

### 桌面端与命令行协同

将 CLI 加入 `PATH` 后打开新终端，用 `flint sessions` 返回的实际会话 ID 替换 `chat-1`。可同时在桌面端处理审批。

```sh
flint status
flint sessions
flint changes chat-1
flint usage chat-1
```

### Linux x86_64 与 macOS arm64

解压对应的 `-cli.tar.gz`，进入解压后的目录执行以下命令。此包提供后台服务和 CLI。命令行目前不能配置厂商与密钥，只有已配置模型的服务才能发送模型请求。

```sh
./install.sh
export PATH="$HOME/.local/bin:$PATH"
flint-daemon desktop-serve
```

保持服务运行，用同一系统账户打开第二个终端，执行以下命令。

```sh
export PATH="$HOME/.local/bin:$PATH"
flint status
```

## 常用快捷键

前五项可在「设置 → 常规与快捷键」中修改。发生冲突时，文本编辑优先于自定义快捷键。中文输入法组词期间，先确认候选词再发送。

| 默认按键 | 功能 |
| --- | --- |
| `Ctrl+N` | 新建会话 |
| `Ctrl+K` | 搜索与命令 |
| `Ctrl+B` | 展开或收起侧栏 |
| `Ctrl+Alt+B` | 展开或收起检查器 |
| `Ctrl+,` | 打开设置 |
| `Ctrl+1` … `Ctrl+9` | 选择列表中前九个会话之一 |
| `Alt+↑` / `Alt+↓` | 侧栏展开时选择上一个或下一个可见会话 |
| `Ctrl+V` | 粘贴文本，使用模型时也可粘贴图片 |
| `/` | 在空输入框开头显示可用的提示词模板 |
| `Enter` / `Shift+Enter` | 发送 / 换行 |
| `Esc` | 关闭搜索或设置，或取消标题编辑 |

## 文档导航

| 我要做什么 | English | 简体中文 |
| --- | --- | --- |
| 配置桌面端并审查一轮任务 | [User guide](docs/USER_GUIDE.md) | [使用手册](docs/zh-CN/USER_GUIDE.md) |
| 排查启动、存储或日志问题 | [FAQ](docs/FAQ.md) | [常见问题](docs/zh-CN/FAQ.md) |
| 执行命令并跟进任务 | [CLI](docs/CLI.md) | [命令行](docs/zh-CN/CLI.md) |
| 配置模型并核对费用 | [Protocols](docs/PROTOCOLS.md) | [协议与计量](docs/zh-CN/PROTOCOLS.md) |
| 审阅 MCP 模板并限制工具权限 | [MCP templates](docs/MCP_TEMPLATES.md) | [MCP 配置模板](docs/zh-CN/MCP_TEMPLATES.md) |
| 配置并审查生命周期钩子 | [Hooks](docs/HOOKS.md) | [生命周期钩子](docs/zh-CN/HOOKS.md) |
| 了解权限与数据流向 | [Security](docs/SECURITY.md) | [安全说明](docs/zh-CN/SECURITY.md) |
| 了解进程隔离与 Linux 可选沙箱 | [Sandbox](docs/SANDBOX.md) | [沙箱说明](docs/zh-CN/SANDBOX.md) |
| 从源码追踪请求流程 | [Architecture](docs/ARCHITECTURE.md) | [架构说明](docs/zh-CN/ARCHITECTURE.md) |
| 在本地构建 Linux 和 macOS 桌面端 | [Cross-platform builds](docs/CROSS_PLATFORM_BUILD.md) | [跨平台构建](docs/zh-CN/CROSS_PLATFORM_BUILD.md) |
| 校验发布包和清单 | [Releasing](docs/RELEASING.md) | [发版指南](docs/zh-CN/RELEASING.md) |

[构建与贡献](CONTRIBUTING.md) · [私下报告漏洞](SECURITY.md) · [变更记录](CHANGELOG.md)
