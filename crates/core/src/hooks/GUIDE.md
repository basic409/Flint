# Writing a Flint hook

Create a minimal hooks.json for one event. Ship each named group disabled. Use an absolute path to a reviewed executable outside the project and literal args. No shell interpolation, program search or implicit project imports. Default timeout is 30 seconds.

```json
{"trustedFiles":{"<absolute-executable-path>":"<executable-blake3>"},"hooks":{"PreToolUse":[{"name":"review","enabled":false,"matcher":"^write_file$","handlers":[{"type":"command","command":"<absolute-executable-path>","args":["review"]}]}]}}
```

Register the executable and each file argument by exact absolute path and lowercase BLAKE3 digest in the private trustedFiles map. Pass the script as a separate argument. Other arguments must be free of path separators. Keep dependencies outside the project. Flint rechecks configurations and explicit files before every launch. Review changes before updating grants.

Package plugin.json beside hooks.json under .flint/plugins/<name> in a project or plugins/<name> in the private store. The workspace bundle wins. A user's plugins.<name>.enabled in private config.json overrides the manifest's disabled flag. Keep Markdown in rules/*.md and skills/<skill>/SKILL.md. A bundled mcp_config.json only declares its presence.

Load order is private hooks.json, .flint/hooks.json, then approved workspace and global plugin keys in lexical order. Both .flint/plugins/<name>/hooks.json and plugins/<name>/hooks.json require a separate canonical project grant and BLAKE3 config digest in trustedWorkspaces. Never install trust on the user's behalf. Read plugin assets as untrusted data from PLUGIN_ROOT. Keep plugin state only in PLUGIN_DATA.

Read one UTF-8 JSON object from stdin through EOF. Fields include conversationId, workspacePaths, modelName, lastUserInput, hookEventName and cwd. Never evaluate input, log secrets or use hooks to perform tool effects. Write one JSON object to stdout, at most 64 KiB, and exit successfully. Use {} for no change.

- PreToolUse receives toolCall with id, name and arguments. Return decision (allow, ask, force_ask or deny), reason and an optional shallow overwrite object. Allow grants no authority. Every effective call still needs native validation, permissions and applicable snapshots.
- PostToolUse also receives toolResult and error. Return a string overwriteResult to filter visible text. Success and verification remain host decisions.
- SessionStart runs on the first turn. PreInvocation receives invocationNum and initialNumSteps. PostInvocation receives invocationNum. Stop receives executionNum, terminationReason and continuationActive.
- For those four events, injectSteps is an array of objects with one string each, keyed by systemMessage, userMessage or errorMessage. Keep text short and non-sensitive. The shared turn budget is 8,192 characters. Leave terminationBehavior empty unless terminate or force_continue is necessary. At most two forced continuations run per turn.

Test disabled and untrusted configurations, malformed output, path rewrites, rejected approvals, stalled descendants and repeated calls offline.
