//! Local daemon client with read-only diagnostics and usage reports.
use flint_daemon::{LocalHistoryClient, LocalHistoryEndpoint, LocalIpcError};
use flint_protocol::{
    AgentMode, BackendControl, DesktopCommand as Command, DesktopReply as Reply, HistoryPage,
    HistoryQuery, ModelRole, Payload, WireU64,
};
use std::{
    env,
    io::{self, BufRead, IsTerminal, Read, Write},
    path::Path,
    process::ExitCode,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod diagnostics;
mod display;
mod events;
mod export;
#[cfg(test)]
use export::Format as ExportFormat;
use export::Options as ExportOptions;
mod manage;
mod review;
#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HELP: &str = "\
flint · 本地诊断和统计，其他操作连接当前用户的 flint-daemon

  flint status                              服务连通性、CLI 版本、会话数与工作区数
  flint server-info                         服务端版本、可执行路径与进程号
  flint daemon-stop [--force]               有活跃任务时拒绝停服，--force 取消全部任务并停服
  flint workspaces                          列出已登记的工作区
  flint add-workspace ABS_PATH              用本地目录的绝对路径登记工作区
  flint sessions [--archived] [--before N]  会话和工作区
  flint search QUERY [--workspace ID] [--limit N] [--text]
                                            全文检索，最多 256 字节，默认 20 条，范围 1–100
  flint rename SESSION TITLE               修改标题
  flint archive SESSION [--undo]           归档或恢复会话
  flint pin SESSION [--undo]               置顶或取消置顶
  flint delete SESSION --confirm           永久删除本地会话历史
  flint remove-workspace ID --confirm      解除登记并保留本地目录
  flint export SESSION [--format markdown|json] [--output FILE]
                                            脱敏导出，默认 Markdown 到标准输出
  flint sessions export SESSION [--format md|txt|json] [--output FILE] [--force]
                         [--include-tools] [--include-thinking]
                                            默认简洁 Markdown，覆盖文件需 --force
  flint new [WORKSPACE_ID]                  创建会话，省略工作区时只对话
  flint history SESSION [--before N]        最近 20 轮
  flint changes SESSION [--before N]        变更和工作树
  flint undo SESSION TURN_ID [--confirm]    默认预览该轮文件，加 --confirm 才撤销
  flint approve SESSION TASK_ID REQUEST_ID --allow-once | --deny
                                             核对并回复一个明确的审批请求
  flint check-worktree SESSION TURN_ID      核对该轮任务工作树并输出 JSON
  flint git branches WORKSPACE_ID            列出分支
  flint git remotes WORKSPACE_ID             列出脱敏远端地址
  flint git summary SESSION TURN_ID          查看工作树摘要
  flint git switch WORKSPACE_ID BRANCH [--create] [--approve | --deny]
  flint git commit SESSION TURN_ID --message MSG [--approve | --deny]
  flint git merge SESSION TURN_ID TARGET_BRANCH [--approve | --deny]
  flint git discard SESSION TURN_ID --confirm [--approve | --deny]
  flint git push WORKSPACE_ID REMOTE SOURCE_BRANCH TARGET_BRANCH [--approve | --deny]
  flint prompts [--workspace ID]             列出提示词模板
  flint shortcuts                            查看快捷键
  flint shortcuts set ACTION=CHORD ...       替换快捷键列表
  flint shortcuts reset                      恢复默认快捷键
  flint mcp list                             列出已登记服务
  flint mcp register ID ABS_PROGRAM [--workspace ID] [--read-only] [--arg VAL]... [--approve | --deny]
  flint mcp remove ID --confirm              解除服务登记
  flint terminal SESSION TURN_ID [--follow] 读取或追尾终端日志
  flint usage SESSION                       单个会话用量和费用
  flint usage [--days N] [--json]             本地用量、消息和已知费用汇总
  flint stats [--days N] [--json]             本地用量、消息和已知费用汇总
  flint doctor [--json]                       离线检查本机环境
  flint events SESSION [--after N] [--follow]
                                            读取一页事件或持续订阅
  flint send SESSION [--planner|--cli] [--full-auto|--mode MODE] [--detach] [--text]
                                            从标准输入读取问题并发送一次
  flint cancel SESSION TASK                 请求停止指定任务

SESSION 形如 chat-1。分页用 next_before，事件用已消费的 sequence。
send 默认用执行模型，--planner 显式编排，--cli 需先在桌面选择只读 CLI。
MODE 可选 ask、plan、sandbox-auto、full-auto。--full-auto 等同于 --mode full-auto。
模式仅用于本轮模型请求，与 --cli 互斥。已保存的模式不可覆盖，无工作区时仅问答。
--text 将工具进度和分离回执写到标准错误。export 默认以 Markdown 脱敏导出到标准输出。
交互输入一行，管道接收最多 65536 字节 UTF-8。工作区任务可能修改文件。
任务审批可在桌面逐次处理。--detach 只返回提交回执。Ctrl+C 断开订阅，任务继续。
Git 写操作和 MCP 登记先向标准错误披露详情。默认或 --deny 拒绝并返回非零。
仅 --approve 批准本次操作。discard 的 --confirm 不能代替 --approve。
体检和汇总可加 --json，订阅逐行输出 EventDelta。--version 显示版本。";

enum Action<'a> {
    Status,
    ServerInfo,
    Shutdown(bool),
    Workspaces,
    AddWorkspace(&'a str),
    Sessions(Option<u32>, bool),
    Search {
        query: &'a str,
        workspace_id: Option<u32>,
        limit: u32,
        text: bool,
    },
    Catalog(Command),
    Review {
        proposal: Command,
        approve: bool,
    },
    Manage(Command),
    Export(ExportOptions<'a>),
    New(Option<u32>),
    History(&'a str, Option<u32>),
    Changes(&'a str, Option<u32>),
    Undo {
        session: &'a str,
        turn: &'a str,
        confirm: bool,
    },
    Usage(&'a str),
    Stats {
        days: Option<u32>,
        json: bool,
    },
    Doctor {
        json: bool,
    },
    Events(&'a str, WireU64, bool),
    Send {
        session: &'a str,
        route: Route,
        mode: Option<AgentMode>,
        detach: bool,
        text: bool,
    },
    Cancel(&'a str, &'a str),
    Approve {
        session: &'a str,
        task: &'a str,
        request: &'a str,
        approved: bool,
    },
    CheckWorktree(&'a str, &'a str),
    Terminal(&'a str, &'a str, bool),
}

#[derive(Clone, Copy)]
enum Route {
    Executor,
    Planner,
    Cli,
}

struct SendOptions {
    route: Route,
    mode: Option<AgentMode>,
    detach: bool,
    text: bool,
}

fn positive(s: &str) -> Option<u32> {
    let n = s.parse::<u32>().ok()?;
    (n != 0 && n.to_string() == s).then_some(n)
}

fn before(args: &[&str]) -> Option<Option<u32>> {
    match args {
        [] => Some(None),
        ["--before", n] => Some(Some(positive(n)?)),
        _ => None,
    }
}

fn parse<'a>(args: &[&'a str]) -> Option<Action<'a>> {
    match args {
        ["search" | "prompts" | "shortcuts", ..] => return manage::parse(args),
        ["git" | "mcp", ..] => return review::parse(args),
        _ => {}
    }
    if !matches!(
        args.first(),
        Some(&"sessions" | &"new" | &"daemon-stop" | &"doctor" | &"stats" | &"usage")
    ) && args
        .get(1)
        .is_some_and(|id| id.is_empty() || id.starts_with('-'))
    {
        return None;
    }
    Some(match args {
        ["status"] => Action::Status,
        ["server-info"] => Action::ServerInfo,
        ["daemon-stop"] | ["daemon", "stop"] => Action::Shutdown(false),
        ["daemon-stop", "--force"] | ["daemon", "stop", "--force"] => Action::Shutdown(true),
        ["workspaces"] => Action::Workspaces,
        ["add-workspace", path] if Path::new(path).is_absolute() => Action::AddWorkspace(path),
        ["sessions", "export", id, rest @ ..] => return export::parse(id, rest, true),
        ["sessions", "--archived", rest @ ..] => Action::Sessions(before(rest)?, true),
        ["sessions", rest @ ..] => Action::Sessions(before(rest)?, false),
        ["rename", id, title] => Action::Manage(Command::RenameSession {
            session_id: (*id).into(),
            title: (*title).into(),
        }),
        ["archive", id] | ["archive", id, "--undo"] => Action::Manage(Command::ArchiveSession {
            session_id: (*id).into(),
            archived: args.len() == 2,
        }),
        ["pin", id] | ["pin", id, "--undo"] => Action::Manage(Command::PinSession {
            session_id: (*id).into(),
            pinned: args.len() == 2,
        }),
        ["delete", id, "--confirm"] => Action::Manage(Command::DeleteSession {
            session_id: (*id).into(),
        }),
        ["remove-workspace", id, "--confirm"] => Action::Manage(Command::RemoveWorkspace {
            workspace_id: positive(id)?,
        }),
        ["export", id, rest @ ..] => return export::parse(id, rest, false),
        ["new"] => Action::New(None),
        ["new", n] => Action::New(Some(positive(n)?)),
        ["history", id, rest @ ..] => Action::History(id, before(rest)?),
        ["changes", id, rest @ ..] => Action::Changes(id, before(rest)?),
        ["undo", session, turn, flags @ ..]
            if !session.trim().is_empty() && !turn.trim().is_empty() && !turn.starts_with('-') =>
        {
            Action::Undo {
                session,
                turn,
                confirm: match flags {
                    [] => false,
                    ["--confirm"] => true,
                    _ => return None,
                },
            }
        }
        ["usage", id] if !id.starts_with('-') && !id.trim().is_empty() => Action::Usage(id),
        ["usage" | "stats", rest @ ..] => {
            let (days, json) = diagnostics::parse_stats(rest)?;
            Action::Stats { days, json }
        }
        ["doctor"] => Action::Doctor { json: false },
        ["doctor", "--json"] => Action::Doctor { json: true },
        ["cancel", id, task] => Action::Cancel(id, task),
        ["approve", session, task, request, flag]
            if [session, task, request]
                .iter()
                .all(|value| !value.trim().is_empty() && !value.starts_with('-'))
                && matches!(*flag, "--allow-once" | "--deny") =>
        {
            Action::Approve {
                session,
                task,
                request,
                approved: *flag == "--allow-once",
            }
        }
        ["check-worktree", session, turn]
            if [session, turn]
                .iter()
                .all(|value| !value.trim().is_empty() && !value.starts_with('-')) =>
        {
            Action::CheckWorktree(session, turn)
        }
        ["terminal", session, turn, rest @ ..]
            if !session.trim().is_empty()
                && !turn.trim().is_empty()
                && !session.starts_with('-')
                && !turn.starts_with('-') =>
        {
            Action::Terminal(
                session,
                turn,
                match rest {
                    [] => false,
                    ["--follow"] => true,
                    _ => return None,
                },
            )
        }
        ["events", id, rest @ ..] => {
            let follow = rest.strip_suffix(&["--follow"]);
            let after = match follow.unwrap_or(rest) {
                [] => WireU64(0),
                ["--after", n] => serde_json::from_value((*n).into()).ok()?,
                _ => return None,
            };
            Action::Events(id, after, follow.is_some())
        }
        ["send", id, rest @ ..] if !id.trim().is_empty() => {
            let mut route = Route::Executor;
            let mut mode = None;
            let mut detach = false;
            let mut text = false;
            let mut flags = rest.iter().copied();
            while let Some(flag) = flags.next() {
                match flag {
                    "--planner" if matches!(route, Route::Executor) => route = Route::Planner,
                    "--cli" if matches!(route, Route::Executor) => route = Route::Cli,
                    "--full-auto" if mode.is_none() => mode = Some(AgentMode::FullAuto),
                    "--mode" if mode.is_none() => {
                        mode = Some(match flags.next()? {
                            "ask" => AgentMode::Ask,
                            "plan" => AgentMode::Plan,
                            "sandbox-auto" => AgentMode::SandboxAuto,
                            "full-auto" => AgentMode::FullAuto,
                            _ => return None,
                        });
                    }
                    "--detach" if !detach => detach = true,
                    "--text" if !text => text = true,
                    _ => return None,
                }
            }
            if matches!(route, Route::Cli) && mode.is_some() {
                return None;
            }
            Action::Send {
                session: id,
                route,
                mode,
                detach,
                text,
            }
        }
        _ => return None,
    })
}

fn prompt(input: &mut dyn BufRead, interactive: bool) -> Result<String> {
    const LIMIT: usize = 64 * 1024;
    let mut bytes = Vec::new();
    let mut bounded = input.take(LIMIT as u64 + 1);
    if interactive {
        bounded.read_until(b'\n', &mut bytes)?;
    } else {
        bounded.read_to_end(&mut bytes)?;
    }
    if bytes.len() > LIMIT {
        return Err("问题超过 65536 字节".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "标准输入需要 UTF-8")?;
    if text.trim().is_empty() {
        return Err("标准输入缺少问题".into());
    }
    Ok(text)
}

fn line(out: &mut dyn Write, value: &impl serde::Serialize) -> Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

fn open_local(endpoint: &LocalHistoryEndpoint) -> Result<LocalHistoryClient> {
    LocalHistoryClient::connect(endpoint).map_err(|_| {
        #[cfg(windows)]
        let hint = "请先启动桌面或运行 flint-daemon desktop-serve";
        #[cfg(unix)]
        let hint = "请先运行 flint-daemon desktop-serve，并检查 ~/.flint 目录权限";
        format!("无法连接当前用户的 Flint 服务。{hint}").into()
    })
}

fn connect(endpoint: &LocalHistoryEndpoint) -> Result<LocalHistoryClient> {
    Ok(handshake(endpoint, thread::sleep)?.0)
}

// The listener can accept a pipe and immediately close it when all slots
// are occupied. Establish admission with a read before sending any user
// command. Only this probe can be repeated, never a proposal or mutation.
fn handshake(
    endpoint: &LocalHistoryEndpoint,
    mut wait: impl FnMut(Duration),
) -> Result<(LocalHistoryClient, Reply)> {
    // Under load the Windows pipe linger worker may take several scheduler
    // turns to finish a close. Keep total admission backoff below one second.
    let mut backoff = [10, 80, 640].into_iter();
    loop {
        let mut client = open_local(endpoint)?;
        let error = match client.command(&Command::ServerInfo {}) {
            Ok(info @ Reply::ServerInfo { .. }) => return Ok((client, info)),
            Ok(_) => return Err(LocalIpcError::InvalidFrame.into()),
            Err(error) => error,
        };
        let disconnected = matches!(error, LocalIpcError::Closed)
            || matches!(&error, LocalIpcError::Io(e) if matches!(e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted));
        if !disconnected {
            return Err(error.into());
        }
        let Some(ms) = backoff.next() else {
            return Err(format!("服务握手期间连接关闭，尚未发送操作，请稍后再试。{error}").into());
        };
        drop(client);
        wait(Duration::from_millis(ms));
    }
}

fn accepted(reply: Reply) -> Result<()> {
    match reply {
        Reply::Accepted {} => Ok(()),
        _ => Err(LocalIpcError::InvalidFrame.into()),
    }
}

fn next_cursor(before: Option<u32>, next: u32) -> std::result::Result<u32, LocalIpcError> {
    if next == 0 || before.is_some_and(|n| n <= next) {
        return Err(LocalIpcError::InvalidFrame);
    }
    Ok(next)
}

fn status(client: &mut LocalHistoryClient, out: &mut dyn Write) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    let mut before = None;
    let mut total = 0_u64;
    loop {
        let Reply::Sessions {
            sessions,
            workspaces: Some(workspaces),
            next_before,
            ..
        } = client.command(&Command::Sessions {
            before,
            archived: None,
        })?
        else {
            return Err(LocalIpcError::InvalidFrame.into());
        };
        total += sessions.len() as u64;
        let Some(next) = next_before else {
            // Each page carries the full workspace list.
            return line(
                out,
                &serde_json::json!({
                    "ok": true, "version": env!("CARGO_PKG_VERSION"),
                    "sessions": total, "workspaces": workspaces.len()
                }),
            );
        };
        if next == 0 || !seen.insert(next) {
            return Err(LocalIpcError::InvalidFrame.into());
        }
        before = Some(next);
    }
}

fn history_page(client: &mut LocalHistoryClient, query: &HistoryQuery) -> Result<HistoryPage> {
    let bytes = client.query(&serde_json::to_vec(query)?)?;
    let page: HistoryPage = serde_json::from_slice(&bytes)?;
    if page.session_id != query.session_id || page.turns.len() > query.limit as usize {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    Ok(page)
}

fn preview_undo(
    session: &str,
    turn: &str,
    mut query: impl FnMut(Command) -> Result<Reply>,
    out: &mut dyn Write,
) -> Result<()> {
    let mut before = None;
    loop {
        let Reply::Changes {
            files, next_before, ..
        } = query(Command::Changes {
            session_id: session.into(),
            before,
        })?
        else {
            return Err(LocalIpcError::InvalidFrame.into());
        };
        // Changes pages do not split turns. Never print diff bodies or unrelated paths.
        let paths: Vec<_> = files
            .into_iter()
            .filter(|file| file.turn_id == turn && !file.undone)
            .map(|file| file.path)
            .collect();
        if !paths.is_empty() {
            return line(
                out,
                &serde_json::json!({
                    "session_id": session, "turn_id": turn, "confirmed": false, "files": paths,
                    "hint": "仅预览。核对文件后，在原命令末尾加 --confirm 执行撤销。"
                }),
            );
        }
        let Some(next) = next_before else {
            return Err("该轮次没有待撤销的文件，请运行 flint changes 核对轮次".into());
        };
        before = Some(next_cursor(before, next)?);
    }
}

struct ApprovalDetails {
    operation: String,
    target: String,
    arguments: Vec<String>,
    impact: String,
    risk: String,
}

fn find_approval(
    client: &mut LocalHistoryClient,
    session: &str,
    task: &str,
    request: &str,
) -> Result<ApprovalDetails> {
    let mut after = events::sync(client, session)?;
    loop {
        let page = events::page(client, session, after)?;
        for event in &page.events {
            if event.task_id != task {
                continue;
            }
            if let Payload::ApprovalRequested {
                request_id,
                operation,
                target,
                arguments,
                impact,
                risk,
                ..
            } = &event.payload
                && request_id == request
            {
                return Ok(ApprovalDetails {
                    operation: operation.clone(),
                    target: target.clone(),
                    arguments: arguments.clone(),
                    impact: impact.clone(),
                    risk: risk.clone(),
                });
            }
        }
        let Some(last) = page.events.last().map(|event| event.sequence) else {
            return Err("没有找到对应的 ApprovalRequested，请先运行 flint events 核对任务".into());
        };
        if last == after {
            return Err("审批事件游标没有前进".into());
        }
        after = last;
        if after == page.head {
            return Err("没有找到对应的 ApprovalRequested，请先运行 flint events 核对任务".into());
        }
    }
}

fn approve(
    endpoint: &LocalHistoryEndpoint,
    session: &str,
    task: &str,
    request: &str,
    approved: bool,
    out: &mut dyn Write,
) -> Result<()> {
    let mut client = connect(endpoint)?;
    let details = find_approval(&mut client, session, task, request)?;
    line(
        out,
        &serde_json::json!({
            "session_id": session,
            "task_id": task,
            "request_id": request,
            "approved": approved,
            "operation": details.operation,
            "target": details.target,
            "arguments": details.arguments,
            "impact": details.impact,
            "risk": details.risk,
        }),
    )?;
    accepted(client.command(&Command::Control {
        session_id: session.into(),
        command: BackendControl::Reply {
            task_id: task.into(),
            request_id: request.into(),
            approved,
        },
    })?)
}

fn check_worktree(
    endpoint: &LocalHistoryEndpoint,
    session: &str,
    turn: &str,
    out: &mut dyn Write,
) -> Result<()> {
    let reply = connect(endpoint)?.command(&Command::CheckWorktree {
        session_id: session.into(),
        turn_id: turn.into(),
    })?;
    if !matches!(&reply, Reply::WorktreeCheck { session_id, .. } if session_id == session) {
        return Err(LocalIpcError::InvalidFrame.into());
    }
    line(out, &reply)
}

fn terminal_page(
    client: &mut LocalHistoryClient,
    session: &str,
    turn: &str,
    after: WireU64,
    snapshot: Option<&mut Option<WireU64>>,
) -> Result<(String, WireU64, WireU64, bool)> {
    let reply = client.command(&Command::ReadTerminal {
        session_id: session.into(),
        turn_id: turn.into(),
        after,
    })?;
    let Reply::TerminalPage {
        mut text,
        next,
        dropped,
        more,
        published,
    } = reply
    else {
        return match reply {
            Reply::NoTerminal {} => Err("该轮次没有托管终端".into()),
            _ => Err(LocalIpcError::InvalidFrame.into()),
        };
    };
    let expected = after
        .0
        .checked_add(dropped.0)
        .and_then(|value| value.checked_add(text.len() as u64))
        .ok_or(LocalIpcError::InvalidFrame)?;
    if next.0 != expected {
        return Err("终端游标不连续，拒绝输出不可信日志".into());
    }
    if let (Some(snapshot), Some(head)) = (snapshot, published) {
        let end = snapshot.get_or_insert(head).0;
        let available = end.saturating_sub(after.0 + dropped.0);
        if available < text.len() as u64 {
            let len = available as usize;
            if !text.is_char_boundary(len) {
                return Err(LocalIpcError::InvalidFrame.into());
            }
            text.truncate(len);
        }
        return Ok((text, next, dropped, more && next.0 < end));
    }
    Ok((text, next, dropped, more))
}

fn terminal(
    endpoint: &LocalHistoryEndpoint,
    session: &str,
    turn: &str,
    follow: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<()> {
    let mut client = connect(endpoint)?;
    let mut after = WireU64(0);
    let mut snapshot = None;
    loop {
        let (text, next, dropped, more) = terminal_page(
            &mut client,
            session,
            turn,
            after,
            (!follow).then_some(&mut snapshot),
        )?;
        if dropped.0 != 0 {
            writeln!(
                err,
                "[terminal output truncated: {} bytes dropped]",
                dropped.0
            )?;
            err.flush()?;
        }
        out.write_all(text.as_bytes())?;
        out.flush()?;
        after = next;
        if !more || (!follow && text.is_empty()) {
            return Ok(());
        }
        if follow {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
fn run(
    action: Action<'_>,
    endpoint: &LocalHistoryEndpoint,
    input: &mut dyn BufRead,
    interactive: bool,
    out: &mut dyn Write,
) -> Result<ExitCode> {
    let mut err = io::sink();
    run_with_err(action, endpoint, input, interactive, out, &mut err)
}

fn run_with_err(
    action: Action<'_>,
    endpoint: &LocalHistoryEndpoint,
    input: &mut dyn BufRead,
    interactive: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<ExitCode> {
    // Single requests only. An approval must keep the original connection.
    let command = |request| -> Result<Reply> { Ok(connect(endpoint)?.command(&request)?) };
    match action {
        Action::Status => status(&mut connect(endpoint)?, out)?,
        Action::ServerInfo => line(out, &handshake(endpoint, thread::sleep)?.1)?,
        Action::Shutdown(force) => {
            let reply = command(Command::Shutdown { force })?;
            match reply {
                Reply::ShutdownBusy { .. } => {
                    line(out, &reply)?;
                    return Ok(ExitCode::FAILURE);
                }
                Reply::Accepted {} => line(out, &reply)?,
                _ => return Err(LocalIpcError::InvalidFrame.into()),
            }
        }
        Action::Workspaces => {
            let Reply::Sessions {
                workspaces: Some(workspaces),
                ..
            } = command(Command::Sessions {
                before: None,
                archived: None,
            })?
            else {
                return Err(LocalIpcError::InvalidFrame.into());
            };
            line(out, &workspaces)?;
        }
        Action::AddWorkspace(path) => {
            let Reply::WorkspaceAdded { workspace } = command(Command::AddWorkspace {
                root_path: path.into(),
            })?
            else {
                return Err(LocalIpcError::InvalidFrame.into());
            };
            line(out, &workspace)?;
        }
        Action::Manage(request) => {
            let reply = command(request)?;
            if !matches!(reply, Reply::Accepted {}) {
                return Err(LocalIpcError::InvalidFrame.into());
            }
            line(out, &reply)?;
        }
        Action::Export(options) => export::run(&mut connect(endpoint)?, options, out)?,
        Action::Search {
            query,
            workspace_id,
            limit,
            text,
        } => {
            let reply = command(Command::SearchHistory {
                query: query.into(),
                workspace_id,
                limit,
            })?;
            manage::search_results(reply, text, out)?;
        }
        Action::Catalog(request) => manage::catalog(&mut connect(endpoint)?, request, out)?,
        Action::Review { proposal, approve } => {
            let mut client = connect(endpoint)?;
            return review::run(
                |request| client.command(request),
                proposal,
                approve,
                out,
                err,
            );
        }
        Action::Sessions(before, archived) => {
            let Reply::Sessions {
                sessions,
                workspaces,
                next_before,
                ..
            } = command(Command::Sessions {
                before,
                archived: archived.then_some(true),
            })?
            else {
                return Err(LocalIpcError::InvalidFrame.into());
            };
            // Never dump the provider catalog or endpoints.
            line(
                out,
                &serde_json::json!({
                    "sessions": sessions, "workspaces": workspaces, "next_before": next_before
                }),
            )?;
        }
        Action::New(workspace_id) => {
            let reply = command(Command::Create { workspace_id })?;
            let Reply::Created { session } = reply else {
                return Err(LocalIpcError::InvalidFrame.into());
            };
            line(out, &session)?;
        }
        Action::History(id, before) => {
            let mut client = connect(endpoint)?;
            events::sync(&mut client, id)?;
            let query = HistoryQuery {
                session_id: id.into(),
                before,
                limit: 20,
            };
            line(out, &history_page(&mut client, &query)?)?;
        }
        Action::Changes(id, before) => {
            let reply = command(Command::Changes {
                session_id: id.into(),
                before,
            })?;
            if !matches!(reply, Reply::Changes { .. }) {
                return Err(LocalIpcError::InvalidFrame.into());
            }
            line(out, &reply)?;
        }
        Action::Undo {
            session,
            turn,
            confirm,
        } => {
            let mut client = connect(endpoint)?;
            if confirm {
                // A lost reply must never cause a second mutation.
                accepted(client.command(&Command::Undo {
                    session_id: session.into(),
                    turn_id: turn.into(),
                })?)?;
                line(out, &Reply::Accepted {})?;
            } else {
                preview_undo(session, turn, |request| Ok(client.command(&request)?), out)?;
            }
        }
        Action::Usage(id) => {
            let mut reply = command(Command::ReadUsageTotals {
                session_id: id.into(),
            })?;
            let Reply::UsageTotals { session_id, totals } = &mut reply else {
                return Err(LocalIpcError::InvalidFrame.into());
            };
            if session_id != id {
                return Err(LocalIpcError::InvalidFrame.into());
            }
            display::redact_totals(totals);
            let mut data = serde_json::to_value(&reply)?;
            display::redact_export(&mut data);
            line(out, &data)?;
        }
        Action::Stats { days, json } => {
            diagnostics::stats(endpoint, days, json, out)?;
        }
        Action::Doctor { json } => return diagnostics::doctor(endpoint, json, out),
        Action::Cancel(id, task) => {
            let reply = command(Command::Cancel {
                session_id: id.into(),
                task_id: task.into(),
            })?;
            accepted(reply)?;
            line(out, &Reply::Accepted {})?;
        }
        Action::Events(id, after, follow) => {
            let mut client = connect(endpoint)?;
            events::sync(&mut client, id)?;
            if follow {
                return events::follow(endpoint, client, id, after, None, out);
            }
            line(out, &events::page(&mut client, id, after)?)?;
        }
        Action::Approve {
            session,
            task,
            request,
            approved,
        } => approve(endpoint, session, task, request, approved, out)?,
        Action::CheckWorktree(session, turn) => check_worktree(endpoint, session, turn, out)?,
        Action::Terminal(session, turn, follow) => {
            terminal(endpoint, session, turn, follow, out, err)?;
        }
        Action::Send {
            session: id,
            route,
            mode,
            detach,
            text,
        } => {
            return send(
                endpoint,
                id,
                SendOptions {
                    route,
                    mode,
                    detach,
                    text,
                },
                prompt(input, interactive)?,
                out,
                err,
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn send_command(
    id: &str,
    turn: &str,
    route: Route,
    mode: Option<AgentMode>,
    prompt: String,
) -> Command {
    match route {
        Route::Cli => Command::SendCli {
            session_id: id.into(),
            turn_id: turn.to_owned(),
            prompt,
        },
        Route::Executor | Route::Planner => Command::Send {
            session_id: id.into(),
            turn_id: turn.to_owned(),
            prompt,
            mode,
            role: if matches!(route, Route::Planner) {
                ModelRole::Planner
            } else {
                ModelRole::Executor
            },
        },
    }
}

fn send(
    endpoint: &LocalHistoryEndpoint,
    id: &str,
    options: SendOptions,
    prompt: String,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<ExitCode> {
    let mut client = connect(endpoint)?;
    let replay_from = events::sync(&mut client, id)?;
    let after = events::page(&mut client, id, replay_from)?.head;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let turn = format!("cli-{}-{now}", std::process::id());
    let command = send_command(id, &turn, options.route, options.mode, prompt);
    // Never retry submission. Only read-only subscriptions reconnect.
    match client.command(&command) {
        Ok(reply) => accepted(reply)?,
        Err(err @ LocalIpcError::Backend(_)) => return Err(err.into()),
        Err(_) => return Err(format!("发送未确认，请先在事件中核对 {turn}，不要重复提交").into()),
    }
    if options.detach {
        line(
            if options.text { err } else { out },
            &serde_json::json!({"session_id": id, "task_id": turn, "after": after}),
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    if options.text {
        events::follow_text(endpoint, client, id, after, Some(&turn), out, err)
    } else {
        events::follow(endpoint, client, id, after, Some(&turn), out)
    }
}

fn main() -> ExitCode {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let Some(args) = args.iter().map(|s| s.to_str()).collect::<Option<Vec<_>>>() else {
        eprintln!("参数需要有效的 Unicode 字符");
        return ExitCode::from(2);
    };
    dispatch(&args, start)
}

fn report_message(error: &(dyn std::error::Error + 'static)) -> String {
    // Backend reasons, parser diagnostics and filesystem errors may quote
    // arbitrary input. Only CLI-authored guidance is safe to pass through.
    if error.is::<LocalIpcError>() || error.is::<serde_json::Error>() {
        return "无法读取本地会话，请确认服务版本匹配、会话存在且导出时空闲".into();
    }
    if let Some(io) = error.downcast_ref::<io::Error>() {
        return match io.kind() {
            io::ErrorKind::AlreadyExists => "输出文件已存在，请检查目标或使用 --force",
            _ => "无法完成输出，请检查目标位置、可用空间和写入权限",
        }
        .into();
    }
    let mut message = serde_json::Value::String(error.to_string());
    display::redact_export(&mut message);
    message.as_str().unwrap_or_default().to_owned()
}

fn dispatch(args: &[&str], execute: impl FnOnce(Action<'_>) -> Result<ExitCode>) -> ExitCode {
    match args {
        [] | ["--help" | "-h"] => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        ["--version"] => {
            println!("flint {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let Some(action) = parse(args) else {
        eprintln!("参数无效。请运行 flint --help");
        return ExitCode::from(2);
    };
    let reporting = matches!(
        action,
        Action::Usage(_) | Action::Stats { .. } | Action::Doctor { .. } | Action::Export(_)
    );
    match execute(action) {
        Ok(code) => code,
        Err(error) => {
            if reporting {
                eprintln!("flint: {}", report_message(error.as_ref()));
            } else {
                eprintln!("flint: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

fn start(action: Action<'_>) -> Result<ExitCode> {
    let endpoint = LocalHistoryEndpoint::default_desktop()
        .map_err(|_| "无法解析当前用户的 Flint 服务地址，请检查用户目录与路径长度")?;
    let stdin = io::stdin();
    let interactive = stdin.is_terminal();
    if interactive && matches!(action, Action::Send { .. }) {
        eprint!("输入问题后按 Enter 发送，Ctrl+C 退出 > ");
    }
    let stderr = io::stderr();
    run_with_err(
        action,
        &endpoint,
        &mut stdin.lock(),
        interactive,
        &mut io::stdout().lock(),
        &mut stderr.lock(),
    )
}
