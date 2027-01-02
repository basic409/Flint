# Frequently asked questions

[Home](../README.md) · **English** · [简体中文](zh-CN/FAQ.md)

[Startup](#why-cant-the-cli-connect) · [Windows 10](#why-does-private-storage-fail-on-windows-10) · [Data](#where-are-my-data-and-keys) · [Models](#why-cant-i-fetch-or-use-a-model) · [Approvals](#why-is-a-task-waiting) · [Performance](#why-is-a-long-session-slow) · [Diagnostics](#how-do-i-export-diagnostics) · [Updates](#why-is-an-update-blocked)

## Why can't the CLI connect?

1. On Windows, start the desktop app and run `.\bin\flint.exe status` from the app folder. The top-level `flint.exe` opens the GUI. If you added `bin` to `PATH` during setup, open a fresh terminal.
2. For a standalone installation, keep `flint-daemon desktop-serve` running in one terminal and run `flint status` in another under the same OS account. The CLI connects to an existing service.
3. Check the executable path and PID in `flint server-info`. Its version and `flint --version` report package versions, which may differ from the release number in **设置 → 应用更新**. If several builds are installed, finish work and fully exit the old one before launching the intended copy.

Run [`flint doctor --json`](CLI.md#service) to separate connection errors from storage problems. If only the daemon check fails, try `flint usage --days 7 --json` to read local totals while the service is stopped. If SQLite cannot open, preserve the complete store before attempting recovery.

## Why does private storage fail on Windows 10?

On Windows 10 build 19045, opening a drive root could report `STATUS_REPARSE_POINT_ENCOUNTERED` even on an ordinary local NTFS volume. Builds containing the fix in [#13](../CHANGELOG.md#unreleased) retry that step only for a verified local disk mapping.

- Check the Windows build with `winver` and record the Flint version. Confirm that the current user's local application data directory is on a local disk. A substituted directory or network drive does not qualify for this retry.
- If the app cannot start, fully exit it and use a build containing the fix when available. Changing the portable app folder alone leaves the data directory unchanged.
- If the error persists, check available space, folder redirection and whether your local user account owns the data directory. The checks on child directories and permissions still apply. Keep the original store intact and private.

## Where are my data and keys?

| Platform | Default data directory | Provider credential protection |
| --- | --- | --- |
| Windows | `%LOCALAPPDATA%\Flint` | DPAPI encrypts the stored record for the current user |
| macOS | `~/.flint` | Keychain |
| Linux | `~/.flint` | Secret Service through `secret-tool` in the user session |

The store includes `history.sqlite3`, settings, snapshots and external data in `blobs`. Treat the entire directory as sensitive. Both Windows distributions share it. Follow the [backup steps](USER_GUIDE.md#updates-and-backups) before migrating. A copied database alone is incomplete.

## Why can't I fetch or use a model?

Check the [protocol and base URL](PROTOCOLS.md#supported-protocols). Use HTTPS or loopback HTTP and keep credentials out of the URL. After changing the protocol or destination, enter the key again. Check that the OS credential service is available in this account.

If the gateway lacks a model catalog, add the exact model ID manually, enable it and select an executor. The Linux/macOS CLI bundle has no provider setup command. A successful `flint status` confirms service connectivity only.

## Why is a task waiting?

Open the same session's **审批** tab and review the target and effect. Approve only the expected request or deny it. A different session's mode cannot resolve this request. After reconnecting, check `flint events SESSION` before submitting again. Interrupted approvals may no longer be valid. See [approval rules](SECURITY.md#approvals).

## Why is a long session slow?

- If the response is still streaming, check the context meter and pending tools. Trim eligible results or start a smaller session. Supply only the relevant files and images.
- If scrolling pauses, use the down arrow to resume following. Load older changes as needed. The terminal retains a bounded tail, so missing early lines can indicate truncation.
- For repeatable storage and terminal checks, developers can run the [performance gate](../benches/perf-gate.md). Its thresholds measure synthetic workloads. Provider latency and desktop frame rate are outside the measurements.

## How do I export diagnostics?

Run the following in a private folder. Substitute the actual session and turn IDs. Wait for the turn to finish before exporting the transcript. Capture terminal output while it is still available.

```sh
flint sessions
flint history chat-1
flint events chat-1 > events.json
flint terminal chat-1 TURN_ID > terminal.txt
flint sessions export chat-1 --format md --output conversation.md
```

`events` returns one page. Use `--after N` with the last consumed sequence for the next page. `terminal` captures available output and reports truncation on standard error. The transcript is redacted on export. Review **all** files manually and remove private paths, source, prompts and credentials. Share only the smallest relevant excerpt with the OS build, app version and steps. For vulnerabilities, [report privately](../SECURITY.md).

If export fails, verify the session ID, wait for pending work and check the daemon connection. Retry with a new filename in an existing writable folder. For a readable copy without a terminal, use [desktop export](USER_GUIDE.md#export-a-session).

## Why is an update blocked?

Finish active tasks and pending Git or MCP approvals. If the download or checksum fails, check free space, access to the release service and write access to the app folder. Retry in **设置 → 应用更新**. Keep the current installation if verification fails.

If GitHub rate-limits the release API, stable builds check the latest stable release and prerelease builds use the repository’s Atom feed. Update notes may be missing on this fallback path. No GitHub sign-in is required.
