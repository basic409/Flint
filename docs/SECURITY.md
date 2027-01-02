# Security and permissions

[Home](../README.md) · **English** · [简体中文](zh-CN/SECURITY.md)

[Data flow](#data-flow) · [Approvals](#approvals) · [Edits](#workspace-changes) · [Reporting](#report-a-problem)

## Data flow

1. Check the destination before entering a key in **厂商与密钥**. The daemon binds the protected record to the provider ID, protocol and normalized endpoint. A changed destination requires a key again. If the [OS credential store](FAQ.md#where-are-my-data-and-keys) is unavailable, credential operations fail without a plaintext fallback.
2. Decide what you can share with each configured provider. A request may include history, workspace rules, selected file contents, tool results and attached images. Check the planner, executor and optional summary model separately. Model requests can use the network. Web tools can contact other sites, and MCP servers receive tool arguments. Windows builds with the updater also check GitHub Releases at startup.
3. Protect your OS account. The desktop and CLI connect to the same per-user service. Another process running under that account can have access to that service. Protect history, backups and clipboard exports even after redaction.

## Approvals

- Start unfamiliar work in controlled approval mode. The daemon checks the operation and resolved targets. Ordinary in-scope edits may proceed after a snapshot. Deletion and higher-risk calls can prompt. Full auto can permit these operations without further confirmation.
- In **审批**, match the session, task, target, arguments and expected effect. Deny unexpected requests. A one-time decision covers that request only. Model text, files and terminal output cannot approve an action. If a connection drops, inspect current events before making another decision.
- Git write commands and MCP registration have separate reviews. Review executable provenance and server arguments. A read-only declaration depends on the service's actual behavior. Full auto can allow MCP calls without a separate prompt. Programs such as [CLI adapters](../crates/cli-host/README.md) run with your OS permissions. Approve only programs you trust.
- The Inspector terminal displays output. It offers no interactive shell. Workspace commands are limited to supported operations. Check which verification ran before relying on a result.

## Workspace changes

1. Check the root before starting. Flint’s built-in edits in a Git repository use a task worktree based on a commit. Do not assume uncommitted files from the original checkout are present. If isolation fails, investigate before proceeding. Non-Git edits affect the original folder directly.
2. Review **变更** and **Git** after a turn. Verify file contents and test results before deciding whether to commit, merge or discard. Flint leaves completed task worktrees for review.
3. Preview recorded edits with `flint undo SESSION TURN_ID`. A snapshot can restore tracked file changes subject to safety checks. It cannot retract a network request, remote change or other external effect. Keep an independent backup.

## Report a problem

Stop unexpected activity, preserve the relevant version and sanitized steps, and follow the [private reporting policy](../SECURITY.md#reporting-a-vulnerability). For routine errors, see [diagnostics](FAQ.md#how-do-i-export-diagnostics).
