# Flint MCP Configuration Templates

**English** &nbsp;|&nbsp; [简体中文](zh-CN/MCP_TEMPLATES.md)

Open **设置 → MCP 服务 → 预设模板**. Choose a category and select **填充到表单** to copy an editable draft. This does not install, start, contact, register or enable a server. Each registration requires validation and your approval.

---

## Built-in drafts

Flint supplies the drafts. Choose a trusted MCP server separately and configure these limits before registration. The read-only column shows the initial setting in the form.

| Service ID | Server and task | Read-only | Limits to set on the server |
| --- | --- | --- | --- |
| `office-review` | A local document reader over stdio checks PDF, DOCX and XLSX titles, page counts and sheet names against a delivery list. | On | Allow read access only to the copies being checked. Disable macros and external links. |
| `duckdb-summary` | A Python server using DuckDB over stdio counts rows and missing values or groups CSV and Parquet data. | On | Limit reads to selected data and predefined queries. Disable custom scripts and arbitrary SQL. |
| `lab-monitor` | An experiment monitor over loopback SSE shows simulation progress, convergence metrics and log summaries. | On | Expose logs for one run. Disable job submission, cancellation and parameter changes. |
| `media-batch` | A local stdio server uses FFmpeg presets to transcode videos or generate thumbnails. | Off | Keep inputs read-only. Allow writes only to a separate output directory and review each destination. |
| `git-search` | A local stdio server searches Git commits by file or keyword and shows diffs. | On | Mount one sanitized repository copy read-only. Disable writes, hooks and remote access. |
| `sqlite-inspect` | A local stdio server inspects SQLite tables and indexes and checks row counts. | On | Open one snapshot read-only. Allow predefined queries on selected tables only. Disable attaching databases and loading extensions. |
| `browser-devtools` | A local MCP bridge over SSE reports console errors, request timings and layout shifts from DevTools. | Off | Use a separate signed-out browser profile. Limit access to the local test page. Disable script execution and form actions. |

## Review a draft

1. Use a unique service ID of up to 20 ASCII letters, digits or hyphens. Select the intended workspace. Filling the form preserves the current scope, which may be global.
2. Replace the example target as described below. Keep credentials out of the form. After registration, Flint can connect automatically to discover tools during a turn. The server receives tool arguments. Tool descriptions and results may reach the model.
3. Keep **声明为只读服务** on only after verifying that the tools have no side effects. It can reduce repeat prompts for eligible calls. It cannot limit file or network access. Turn it off if unsure. Full auto can allow tool calls without another prompt.
4. Select **发起审批登记**. Check the ID, target, fixed arguments, digest and risk notice. Choose **拒绝** for any mismatch. Correct the draft and request review again.
5. Choose **批准登记** only after checking the details. Flint rechecks the target before saving. If the connection closes or the request expires, start a new review. Use [`flint mcp list`](CLI.md) to verify registration.

### Local stdio

Replace the entire placeholder, including the example filename such as `office-mcp.exe`, with the absolute path to a trusted local MCP executable. Keep it outside project directories and Flint's data directory. A Python interpreter or FFmpeg alone cannot serve MCP.

The form splits fixed arguments on whitespace. Keep `--transport stdio` only if the server accepts these two arguments. Otherwise clear the field or enter the required literals. Use letters A–Z or a–z, digits, hyphens, underscores and periods. Do not paste a shell command, a file path or an environment variable into this field.

Flint calculates the BLAKE3 digest of the executable. Compare it with the digest of a trusted copy before approval. The program runs with your OS permissions. If the binary changes, verify its source again. To reuse the same ID, remove the old registration with **解绑 MCP 服务** and submit the new version for review.

### Loopback SSE

The examples use `http://127.0.0.1:8787/sse` for the monitor and `http://127.0.0.1:8790/sse` for the DevTools bridge. Use the bridge's MCP endpoint. A browser debugging port alone cannot serve MCP.

Bind the service only to loopback. Use HTTP with `127.0.0.1` or `[::1]`, an explicit port and the actual path. Omit credentials, query strings and fragments. Leave the program and arguments empty.

Registration computes the BLAKE3 digest of the normalized URL without contacting the server. The digest cannot identify the listening process. Check which process owns the port before approval and again after a restart or port change.

## Test a connection and limit tools

1. In **设置 → MCP 服务**, check the ID, scope and target. Choose **测试连接** only for a trusted server. This can start the registered stdio program or contact the loopback SSE endpoint. Flint initializes the connection, lists tools and closes it without invoking a tool.
2. When the server is online and reports tools, open **工具列表**. Turn off tools you do not need and wait for the save to finish. Flint saves exclusions by server and tool name across restarts, hides disabled tools from the model and checks again before dispatch. Re-enabling a tool requires fresh approval when applicable.
3. If a save is unconfirmed, test the connection again to reload the saved selection. Check the list again after upgrades because new tools may appear.

For **待审批**, review the registration first. For **配置错误**, check the bound project, executable and fixed arguments. For **离线** or a timeout, check the listener and startup time. Discovery has a two-second deadline. A successful test confirms discovery only. Check each tool's permissions and effects separately.
