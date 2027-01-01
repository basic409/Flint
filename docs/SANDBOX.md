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
the leader's ID stays reserved until the last signal. The host then reaps the
leader. A descendant that leaves the group can outlive it. Direct execution
retains the user's file and network permissions.

## Optional Bubblewrap on Linux

The host can call `SandboxCapability::probe()`, then pass the result, workspace,
approved program and arguments to `SandboxConfig::plan`. Planning builds an
argument vector without invoking a shell. `SandboxPlan::command()` prepares a
local command with a cleared environment for a supervisor such as
`StdioPeer::start`. The caller still approves the executable and protects
the workspace from replacement through launch. Existing Stop Hook approval
rules and default launches are unchanged.

The Linux probe runs only `/usr/bin/bwrap --version`. It does not test whether
the kernel will permit mounts or namespaces. Windows and macOS report
Bubblewrap as unavailable. A request for `Bubblewrap` fails when unavailable
unless the caller sets `allow_fallback_to_direct = true`. Check
`plan.fell_back()` before launch. Setup or execution failures never trigger
a direct retry.

- The plan mounts `/usr`, `/bin`, `/lib` and, when present, `/lib64` read-only.
  It sets up private `/proc`, `/dev` and a temporary filesystem at `/tmp`.
- The workspace is the only writable host bind and the starting directory.
  Use an absolute, canonical directory below the root. Control characters,
  path traversal and conflicts with system mounts are rejected. The executable
  must be visible inside these mounts.
- The plan requests separate PID, IPC, UTS and network namespaces, a new
  session and termination on parent death. Only `allow_network = true` shares
  the host network and adds a read-only bind for `/etc/resolv.conf`.
