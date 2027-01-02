# Flint lifecycle hooks

**English** &nbsp;|&nbsp; [简体中文](zh-CN/HOOKS.md)

Use a hook to request review, filter a result or add context to a model request. These six Antigravity-style events run in desktop BYOK workspace turns. Plain chats, CLI sessions, background summaries and host verification programs are outside this loop.

## Configure a command

Place the example in the private Flint store as `hooks.json`. The default location is `%LOCALAPPDATA%/Flint` on Windows and `~/.flint` on Unix. Replace both path placeholders with the same reviewed executable outside the project. Enter its lowercase BLAKE3 digest and check the arguments before changing `enabled` to `true`. Global hooks apply to every workspace.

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

Each event has an ordered array of named hooks. Use 1–64 ASCII letters, digits, underscores or hyphens for hook and plugin names. Only an explicit `enabled: true` activates a group. Write one command directly in the group or put several in `handlers` (also accepted as `hooks`). A child with `enabled: false` is skipped. The outer `hooks` wrapper is optional.

Set `command` to one absolute, local executable path. Windows requires an `.exe`. Pass up to 64 literal strings in `args`. Flint performs no shell expansion or program search. The process starts in the executable directory to avoid implicit project imports. The workspace is available in the input. Use `timeout` in seconds or `timeoutMs` in milliseconds, which takes precedence. The default is 30 seconds, the maximum is 120 seconds and the turn deadline still applies.

For existing configurations, add `trustedFiles` to the private file before enabling hooks. Include the executable (up to 128 MiB) and each file argument (up to 4 MiB) under its exact absolute path. For example, with a Python interpreter as `command`, use `"args": ["-I", "-S", "<absolute-script-path>"]` and register both files. Pass paths as separate arguments. Relative paths, separators in other arguments and bare file names beside the executable are rejected. Changes to an interpreter or script require a new review and digest.

## Package a plugin

Create `.flint/plugins/format/plugin.json` in a workspace or `plugins/format/plugin.json` in the private Flint store. The directory name identifies the plugin. A workspace copy shadows the entire global copy, even when disabled. Existing workspace directories with only `hooks.json` still work as hook-only plugins.

```json
{
  "name": "Format helpers",
  "description": "Review formatting before a write",
  "version": "1.0.0",
  "author": "Example team",
  "homepage": "https://example.org/format",
  "repository": "https://example.org/format/source",
  "disabled": true
}
```

All fields are optional. The display name defaults to the directory name and `disabled` defaults to false. Metadata strings never select paths. Invalid manifests are skipped. Keep each JSON file within 64 KiB.

| File beside the manifest | Effect |
| --- | --- |
| `rules/*.md` | Adds top-level Markdown rules to workspace model context. |
| `skills/<skill>/SKILL.md` | Adds the skill instructions to the same context. |
| `hooks.json` | Requires independent approval as described below. |
| `mcp_config.json` | Presence only. Flint never imports or starts servers from this file. Register and approve servers separately in Flint. |

Review plugin Markdown before using a workspace. Enabled documents may be sent to the configured model. Flint labels each document with its plugin-relative key, such as `plugins/format/skills/check/SKILL.md`. It skips unsafe links, non-UTF-8 text and documents rejected by the outbound filter. Use at most 128 entries per directory. Each scan considers up to 512 rule and skill candidates. Context uses at most 128 documents and 64 KiB in total, in plugin directory order, rules before skills. Documents grant no tool permissions or exemptions from approvals and pre-write snapshots.

### Save a personal choice

Merge this entry into `config.json` in the **private Flint store**. Set `enabled` to false to turn the plugin off. The explicit choice overrides the manifest for this directory name across workspaces and survives updates and reinstalls.

```json
{"plugins":{"format":{"enabled":true}}}
```

Hosts can call `flint_core::plugins::discover(store, workspace)` for the inventory and `flint_core::plugins::set_enabled(store, "format", true)` to save a choice. The setter preserves other settings and never edits a bundle. Disabled plugins remain visible. Their instructions and commands are excluded from new turns. A missing or invalid grant cannot be repaired by enabling a plugin.

## Authorize a workspace or plugin

A repository cannot authorize itself. Review the full configuration and all code it invokes. Add `trustedWorkspaces` alongside `trustedFiles` in the private file. Match the canonical project path exactly. For each approved file, enter the lowercase BLAKE3 digest of its exact bytes, for example from `b3sum .flint/hooks.json`. Review again after a change. Keep executables, scripts and dependencies in a trusted installation outside editable projects. Flint checks the entry points and explicit file arguments. It cannot track arbitrary imports or files loaded by the program.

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

Flint freezes commands at the start of a turn. Each event runs private hooks, then `.flint/hooks.json`, then approved workspace and global plugins in lexical grant-key order. A global plugin uses `plugins/<name>/hooks.json` in each approved workspace's grant. A workspace plugin uses `.flint/plugins/<name>/hooks.json`. Grants never transfer between the two. Plugin hook names are qualified as `directory:hook`.

Limits are 64 KiB per configuration, 32 grant entries and 64 active handlers. Missing or stale grants are skipped. Before each launch Flint rechecks the private and applicable configurations, plugin selection and enabled state, executable and file arguments. A failed check stops the handler before it starts.

Only plugin commands receive `PLUGIN_ROOT` (the approved plugin directory) and `PLUGIN_DATA` (a per-project, per-plugin directory under `hook-data` in the private store). Treat plugin files as untrusted input. Flint checks directories for links and rejects linked configuration files and executables. It clears inherited variables, retaining only `SystemRoot` on Windows. Commands run with the user's operating-system privileges. Process supervision does not isolate filesystem or network access. Never use a hook to execute repository scripts or perform edits outside the tool flow.

## Read one event

Read a UTF-8 JSON object from standard input through EOF. Common fields are `conversationId`, `workspacePaths`, `modelName`, `lastUserInput`, `hookEventName` and `cwd`. The workspace list contains the current root, which can change to an isolated checkout after tool binding. Treat prompts and tool data as sensitive even after filtering.

| Event | When it runs | Additional input |
| --- | --- | --- |
| `SessionStart` | First workspace turn of a chat | None |
| `PreInvocation` | Before preparing each model step | `invocationNum` starts at 1. `initialNumSteps` counts the current chat messages before injection, excluding the separate tool transcript. |
| `PostInvocation` | After a completed model stream, before dispatch | `invocationNum` |
| `PreToolUse` | Before the effective tool call is checked | `toolCall` with `id`, `name` and `arguments` |
| `PostToolUse` | Before storing the result and sending it to the model | `toolCall`, `toolResult` and `error` (null on success, failure text otherwise) |
| `Stop` | At a proposed final answer, before host verification | `executionNum` starts at 1, `terminationReason` is `completed` or `tool_error`, and `continuationActive` records a prior forced continuation. |

Tool hooks can set `matcher` on the group or handler. A handler pattern takes precedence. Omit it to match all tools. Matching searches case-sensitive ASCII tool names. Use `^` and `$` for a full match. Supported syntax includes literals, `.`, alternation, grouping, character classes, ranges, `\d`, `\w`, `?`, `*` and `+`. Patterns are limited to 256 bytes and 16 nested groups. Counted repeats, lookaround and backreferences are unsupported.

## Return one decision

Write one UTF-8 JSON object to standard output and exit successfully. Return `{}` for no change. The next examples show a pre-tool reply, a post-tool reply and a reply for any of the other four events.

```json
{"decision":"ask","reason":"Review this path","overwrite":{"path":"notes.txt"}}
```

```json
{"overwriteResult":"[filtered]"}
```

```json
{"injectSteps":[{"systemMessage":"Keep the review short."},{"userMessage":"Check tests."},{"errorMessage":"Missing report."}],"terminationBehavior":""}
```

- `PreToolUse` accepts `decision`, `reason` and `overwrite`. The strongest decision wins in the order `deny`, `force_ask`, `ask`, `allow`. Both ask modes require separate one-shot confirmation. An approval or an allow decision leaves all native checks in place. Arguments merge at the top level, replacing nested values as a whole. Each later handler sees the current arguments. Flint checks the final call against mode, plan scope, workspace paths, permissions and snapshot requirements.
- `PostToolUse` accepts a string `overwriteResult`. Later handlers see the replacement. The success flag, snapshots and verification evidence stay under host control. For a delegated task the replacement affects the summary only.
- Other events accept `injectSteps` and `terminationBehavior`. Each step contains one string field, `systemMessage`, `userMessage` or `errorMessage`. Errors become labeled user context. Flint filters sensitive lines and clips to 8,192 characters per turn, with at most 32 steps per reply. Injections affect subsequent requests in this turn. An empty behavior keeps normal control flow. `terminate` cancels an early step or ends continuation at the final boundary. `force_continue` requests one more pass, at most twice per turn. Termination wins. Verification, cancellation, deadlines and budgets retain priority.

## Test and diagnose

Standard input is limited to 4 MiB and standard output to 64 KiB. On timeout or cancellation Flint stops the Windows job or Unix process group. Handlers must keep descendants in that group. Invalid configurations and responses produce diagnostics without dumping streams. A failed pre-tool handler denies the call. Malformed optional fields preserve a denial or review request and invalidate an allow decision. A failed post-tool handler masks the text. Other malformed replies contribute no instructions.

Use `flint_core::hooks::development_guide()` to read the embedded Markdown authoring guide. Test with a disposable workspace, an unapproved configuration, rewritten paths, rejected approvals, repeated continuations and a stalled child. Keep all diagnostics off standard output.
