# Flint MCP Configuration Templates

**English** &nbsp;|&nbsp; [简体中文](zh-CN/MCP_TEMPLATES.md)

Templates reduce typing errors in the desktop MCP form. **Fill form** (填充到表单) copies an editable draft. It does not install, start, contact, register, or enable a server. Every registration still requires validation and manual review.

---

## Built-in Drafts

| Service ID | Task | Prerequisites | Minimum access |
| --- | --- | --- | --- |
| `office-review` | Check titles, page counts, and sheet names against a PDF, DOCX, and XLSX delivery list | A local stdio MCP server that reads these formats | Read only the copies being checked. Disable macros and external links. |
| `duckdb-summary` | Count rows and missing values or group CSV and Parquet data | A Python environment with DuckDB and a stdio MCP server exposing predefined queries | Provide read-only access to selected data. Disable arbitrary scripts and free-form SQL. |
| `lab-monitor` | Inspect simulation progress, convergence metrics, and log summaries | A local experiment monitor serving MCP over loopback SSE | Read logs for one run. Disable job submission, cancellation, and parameter changes. |
| `media-batch` | Transcode videos or generate thumbnails with fixed presets | FFmpeg and a local stdio MCP server for batch processing | Keep inputs read-only. Allow writes only to a separate output directory and review each destination before writing. |

## Review a Draft

1. Choose a category and check the preview. Select **Fill form** to edit the fields. Use a unique service ID and choose the intended workspace. The template leaves the current scope unchanged, which may be global.
2. Replace the example program or endpoint using the instructions below. Verify the server's source and restrict its access before registration.
3. Check the read-only suggestion. The first three drafts suggest read-only access. Keep the declaration only after verifying that the tools have no side effects. It can reduce repeat prompts for eligible calls and does not restrict filesystem access. Leave it off for media output or if unsure.
4. Request registration approval. Check the service ID, target, arguments, digest, and risk notice. Reject any mismatch, correct the draft, and request review again. Review each subsequent approval prompt before allowing a tool call.

### Local stdio

Replace the placeholder path (for example, the one ending in `office-mcp.exe`) with the absolute path to a trusted local MCP executable outside project directories and Flint's data directory. A Python interpreter or FFmpeg alone cannot serve MCP.

The form splits fixed arguments on whitespace. Keep `--transport stdio` only if the server accepts those two arguments. Otherwise, replace them with the required literal arguments or clear the field. Do not paste a shell command.

### Loopback SSE

`http://127.0.0.1:8787/sse` is an example. Bind the server only to loopback. Verify which local process owns the port and use its actual port and path. Keep the program and arguments empty. Omit query strings and fragments.

Registration checks the endpoint without contacting the server. Another process can later reuse the port. Verify the listener again after a restart or a port change.

Use [`flint mcp list`](CLI.md) to check registered servers. Unsubmitted drafts do not appear in the list.

## Test a connection and limit tools

1. In **设置 → MCP 服务**, check the service ID, scope and target. Choose **测试连接** only for a trusted server. This can start the registered stdio program or contact the loopback SSE endpoint. Flint initializes the connection, lists tools and closes it without invoking a tool. The elapsed time covers discovery.
2. When the server is online and reports tools, open **工具列表**. Turn off individual tools and wait for the save to finish. Flint stores exclusions by server and tool name, omits them from model discovery and checks them again before dispatch. The selection survives a restart. Re-enabling a tool requires a fresh approval when applicable.
3. If a save is unconfirmed, test the connection again to reload the saved selection. Repeat the check after a server upgrade because new tool names can appear.

For **待审批**, review the registration first. For **配置错误**, check the bound project, executable and fixed arguments. For **离线** or a timeout, check the listener and the server's startup time. Discovery has a two-second deadline. A successful test confirms discovery only. Check each tool's permissions and effects separately.
