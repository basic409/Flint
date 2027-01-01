# CLI 进程隔离

[English](../SANDBOX.md)

## 进程回收

`flint-cli-host` 默认使用 `Direct`。Windows 先挂起启动进程，再将它加入 Job Object。
最后一个 Job 句柄关闭时，系统终止其中剩余的进程。Unix 在执行程序前创建进程组，
PTY 中继进程与它启动的子进程共用这一组。

Unix 上，组长正常退出、任务取消、超时和管理对象释放都走同一套清理流程。
宿主向整个进程组发送 `SIGTERM`，等待 50 毫秒，再向剩余成员发送 `SIGKILL`。
宿主用 `waitid(WNOWAIT)` 检查退出状态，发完最后一个信号才回收组长，避免组号被提前复用。
主动脱离进程组的后代可能继续运行。直接执行保留当前用户的文件和网络权限。

## Linux 可选的 Bubblewrap

宿主可以调用 `SandboxCapability::probe()`，把结果、工作区、已批准的程序及参数传给
`SandboxConfig::plan`。规划器逐项构建参数，不调用 Shell。`SandboxPlan::command()`
清空继承环境并准备本机命令，供 `StdioPeer::start` 等入口托管。调用方仍需审批程序，
并确保工作区在启动前没有被替换。现有 Stop Hook 审批规则和默认启动方式保持不变。

Linux 仅运行 `/usr/bin/bwrap --version` 探测版本。探测成功不能保证内核允许创建命名空间
或挂载。Windows 和 macOS 报告 Bubblewrap 不可用。请求 `Bubblewrap` 时，若工具不可用，
默认返回错误。只有显式设置 `allow_fallback_to_direct = true` 才允许回退，启动前可通过
`plan.fell_back()` 确认。沙箱设置或程序执行失败后不会自动改为直接执行。

- 只读挂载 `/usr`、`/bin`、`/lib` 和存在时的 `/lib64`。单独挂载 `/proc`、`/dev`，
  并为 `/tmp` 创建临时文件系统。
- 工作区是唯一可读写的宿主绑定目录，也是初始工作目录。须使用根目录下的规范绝对路径。
  拒绝根目录、控制字符、路径穿越和与系统挂载冲突的路径。程序必须在挂载范围内可见。
- 默认隔离 PID、IPC、UTS 和网络命名空间，创建新会话，并要求父进程退出时终止。
  只有 `allow_network = true` 才共享宿主网络并只读挂载 `/etc/resolv.conf`。
