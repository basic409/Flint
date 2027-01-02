# CLI process isolation

[简体中文](zh-CN/SANDBOX.md)

## Process lifetime

`flint-cli-host` defaults to `Direct`. On Windows the host starts the process
suspended and assigns it to a Job Object. Closing the last job handle ends
the remaining processes. On Unix the host creates a process group before
exec. The PTY relay and its child share that group.

On Unix, normal exit, cancellation, timeout and owner cleanup all follow the
same sequence. The host sends `SIGTERM` to the group, waits 50 ms, then sends
`SIGKILL` to remaining members. It checks for exit with `waitid(WNOWAIT)` so
the leader's ID stays reserved until the last signal. The host then waits for
the leader. If that wait times out, dropping the job gives it one more bounded
wait without sending more signals. A descendant that leaves the group can
outlive it. Direct execution retains the user's file and network permissions.

## Optional Bubblewrap on Linux

The host can call `SandboxCapability::probe()`, then pass the result, workspace,
approved program and arguments to `SandboxConfig::plan`. A Bubblewrap plan puts
`--` before the program path and passes each argument separately, without a
shell. `SandboxPlan::command()` clears the inherited environment and prepares
a local command for a supervisor such as `StdioPeer::start`. The caller must
approve the program and its arguments and prevent workspace replacement until
the process starts. Existing Stop Hook approvals and default launches are
unchanged.

The Linux probe runs only `bwrap --version` at the fixed system location. It does not test whether
the kernel will permit mounts or namespaces. Windows and macOS report
Bubblewrap as unavailable. A request for `Bubblewrap` fails when unavailable
unless the caller sets `allow_fallback_to_direct = true`. Check
`plan.fell_back()` before launch. A direct fallback retains the user's network
access even when `allow_network = false`. Setup or execution failures never
trigger a direct retry.

- The plan mounts the system directories `usr`, `bin`, `lib` and, when present, `lib64` read-only.
  It creates private `proc` and `dev` mounts and a temporary filesystem for `tmp`.
- The workspace is the only writable host bind and the starting directory.
  Use absolute paths for the workspace and program. The planner rejects the
  root, control characters, empty components, `.` and `..`. The workspace must
  avoid system mounts. On Linux, `command()` requires an existing, canonical
  workspace directory even for an explicit fallback. The program must be
  visible inside the sandbox when Bubblewrap runs.
- The plan requests separate PID, IPC and UTS namespaces, a new session
  (`--new-session`) and termination on parent death (`--die-with-parent`).
  By default, `--unshare-net` isolates the network. Setting `allow_network = true`
  shares the host network and mounts the host's `resolv.conf` read-only.
