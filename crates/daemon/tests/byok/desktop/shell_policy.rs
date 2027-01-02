use super::*;
use std::time::Instant;

const TOOL: &str = "run_workspace_command";
#[cfg(windows)]
const PYTHON: &str = "python";
#[cfg(unix)]
const PYTHON: &str = "python3";

// Exercise the desktop IPC, model stream, native dispatch and persisted event
// stream together. The only provider here is a local test listener.
fn run(
    mode: AgentMode,
    commands: Vec<Value>,
    prepare: impl FnOnce(&Path) -> Test,
    observe: impl FnOnce(&Path, &mut LocalHistoryClient, &mut SessionCursor) -> Test,
    check: Option<fn(Value)>,
) -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    prepare(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&Command::SelectMode {
        session_id: session.clone(),
        mode,
    })?;
    let provider = thread::spawn(move || {
        let tools = commands
            .into_iter()
            .map(|args| (TOOL, args))
            .collect::<Vec<_>>();
        let first = respond(&listener, &calls(&tools));
        let schema = &first["tools"]
            .as_array()
            .expect("definitions")
            .iter()
            .find(|t| t["function"]["name"] == TOOL)
            .expect("command tool")["function"]["parameters"];
        assert_eq!(schema["required"], json!(["program", "args"]));
        assert_eq!(schema["properties"]["args"]["items"]["type"], "string");
        assert_eq!(
            schema["properties"]["args"]["maxItems"],
            flint_core::WorkspaceCommand::MAX_ARGS
        );
        assert_eq!(schema["properties"]["cwd"]["type"], "string");
        assert_eq!(schema["properties"]["timeout_secs"]["maximum"], 120);
        assert_eq!(schema["additionalProperties"], false);
        if mode == AgentMode::Ask {
            assert!(!has_tool(&first, "write_file"));
        }
        if let Some(check) = check {
            let last = respond(&listener, &full_body());
            check(last["messages"].clone());
        }
    });
    client.command(&send(&session, "shell", "检查项目"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    observe(&root, &mut client, &mut cursor)?;
    provider.join().expect("provider");
    drop(client);
    server.shutdown()?;
    Ok(())
}

fn failed(event: Payload) -> bool {
    matches!(
        event,
        Payload::TaskStateChanged {
            state: TaskState::Failed
        }
    )
}

#[test]
fn probe_then_identical_commands_require_distinct_one_shot_replies() -> Test {
    for mode in [AgentMode::Ask, AgentMode::SandboxAuto] {
        let command = json!({"program":PYTHON,"args":["check.py","one argument"],"cwd":"sub","timeout_secs":8});
        run(
            mode,
            vec![
                json!({"program":"git","args":["--version"]}),
                command.clone(),
                command,
            ],
            |root| {
                fs::create_dir(root.join("sub"))?;
                fs::write(
                    root.join("sub/check.py"),
                    r#"import sys
assert sys.argv[1:] == ['one argument']
with open('runs', 'a') as f:
    f.write('x')
print('checked')
"#,
                )?;
                Ok(())
            },
            |root, client, cursor| {
                let dir = fs::canonicalize(root.join("sub"))?;
                let mut tickets = Vec::new();
                let mut results = Vec::new();
                let mut resolved = Vec::new();
                for approve in [true, false] {
                    workflow(client, cursor, |event| {
                        match event {
                            Payload::ToolCompleted { success, .. } => results.push(success),
                            Payload::ApprovalResolved { approved, .. } => resolved.push(approved),
                            Payload::ApprovalRequested {
                                request_id,
                                operation,
                                arguments,
                                target,
                                risk,
                                ..
                            } => {
                                assert_eq!(operation, TOOL);
                                assert_eq!(Path::new(&target), dir);
                                assert!(Path::new(&arguments[0]).is_absolute());
                                assert_eq!(
                                    &arguments[1..],
                                    [
                                        "check.py",
                                        "one argument",
                                        "timeout_ms=8000",
                                        "max_output_bytes=65536",
                                        &format!("program={PYTHON}")
                                    ]
                                );
                                assert!(risk.contains("项目代码"));
                                assert!(!tickets.contains(&request_id));
                                tickets.push(request_id);
                                return true;
                            }
                            _ => {}
                        }
                        false
                    })?;
                    assert_eq!(results.len(), tickets.len());
                    assert!(results.iter().all(|ok| *ok));
                    if approve {
                        assert!(!dir.join("runs").exists());
                    } else {
                        assert_eq!(fs::read(dir.join("runs"))?, b"x");
                        assert!(
                            client
                                .command(&Command::Control {
                                    session_id: cursor.session_id.clone(),
                                    command: BackendControl::Reply {
                                        task_id: "shell".into(),
                                        request_id: tickets[0].clone(),
                                        approved: true
                                    },
                                })
                                .is_err()
                        );
                    }
                    workspace_tools::reply(
                        client,
                        &cursor.session_id,
                        "shell",
                        tickets.last().expect("ticket").clone(),
                        approve,
                    )?;
                }
                workflow(client, cursor, |event| {
                    match &event {
                        Payload::ApprovalResolved { approved, .. } => resolved.push(*approved),
                        Payload::ToolCompleted { success, .. } => results.push(*success),
                        Payload::ApprovalRequested { .. } => panic!("unexpected third prompt"),
                        _ => {}
                    }
                    if mode == AgentMode::Ask {
                        completed(event)
                    } else {
                        failed(event)
                    }
                })?;
                assert_eq!(resolved, [true, false]);
                assert_eq!(results, [true, true, false]);
                assert_eq!(fs::read(dir.join("runs"))?, b"x");
                Ok(())
            },
            Some(|messages| {
                let text = messages.to_string();
                assert!(
                    text.contains("git version")
                        && text.contains("checked")
                        && text.contains("ApprovalRejected")
                );
            }),
        )?;
    }
    Ok(())
}

#[test]
fn full_auto_runs_project_tests_without_a_ticket() -> Test {
    run(
        AgentMode::FullAuto,
        vec![json!({"program":PYTHON,"args":["-m","unittest","test_sample"],"cwd":"tests"})],
        |root| {
            fs::create_dir(root.join("tests"))?;
            fs::write(
                root.join("tests/test_sample.py"),
                r#"import unittest
class Sample(unittest.TestCase):
    def test_add(self):
        self.assertEqual(1 + 1, 2)
"#,
            )?;
            Ok(())
        },
        |_, client, cursor| {
            let mut ran = false;
            workflow(client, cursor, |event| {
                assert!(!matches!(event, Payload::ApprovalRequested { .. }));
                if let Payload::ToolCompleted {
                    success, output, ..
                } = &event
                {
                    assert!(success);
                    let text = output.as_ref().expect("inline").as_str();
                    assert!(text.starts_with("exit_code=0 elapsed_ms="));
                    ran = text.contains("Ran 1 test");
                }
                completed(event)
            })?;
            assert!(ran);
            Ok(())
        },
        Some(|messages| assert!(messages.to_string().contains("Ran 1 test"))),
    )
}

#[test]
fn full_auto_denies_escapes_invalid_limits_and_forbidden_commands() -> Test {
    let commands = vec![
        json!({"program":"git","args":["--version"],"cwd":"../outside"}),
        json!({"program":"git","args":["--version"],"cwd":"link"}),
        json!({"program":"git","args":["--version"],"timeout_secs":121}),
        json!({"program":"git","args":["--version"],"timeout_secs":0}),
        json!({"program":"git","args":["--version"],"timeout_secs":u64::MAX}),
        json!({"program":"git","args":["--version"],"timeout_ms":100}),
        json!({"program":"git","args":"--version"}),
        json!({"program":"git","args":["--version"],"shell":true}),
        json!({"program":"where","args":["/?"],"cwd":".","cwd_rel":"."}),
        json!({"program":"where","args":["/?"],"timeout_secs":1,"timeout_ms":1000}),
        json!({"program":"cmd","args":["/c","echo"]}),
        json!({"program":"sh","args":["-c","echo"]}),
        json!({"program":"sudo","args":["--version"]}),
        json!({"program":"cargo","args":["test","--","shutdown"]}),
    ];
    const INVALID: &str = "Unknown tool or invalid tool arguments.";
    const LIMITS: &str = "invalid command or execution limits";
    const DENIED: &str = "Operation refused: UnknownImpact";
    const EXPECTED: [&str; 14] = [
        "invalid workspace-relative path",
        "use a workspace directory without links",
        LIMITS,
        LIMITS,
        INVALID,
        INVALID,
        INVALID,
        INVALID,
        INVALID,
        INVALID,
        DENIED,
        DENIED,
        DENIED,
        DENIED,
    ];
    assert_eq!(commands.len(), EXPECTED.len());
    let labels = commands
        .iter()
        .map(|args| match args["program"].as_str() {
            Some("cmd" | "sh" | "sudo") => None,
            other => other.map(str::to_owned),
        })
        .collect::<Vec<_>>();
    run(
        AgentMode::FullAuto,
        commands,
        |root| {
            let outside = root.with_file_name("outside");
            fs::create_dir(&outside)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(outside, root.join("link"))?;
            #[cfg(windows)]
            if let Err(error) = std::os::windows::fs::symlink_dir(outside, root.join("link")) {
                // Some Windows test accounts lack the create-symbolic-link right.
                if error.raw_os_error() != Some(1314) {
                    return Err(error.into());
                }
                fs::write(root.join("link"), "not a directory")?;
            }
            Ok(())
        },
        |_, client, cursor| {
            let mut refused = Vec::new();
            let mut started = Vec::new();
            workflow(client, cursor, |event| {
                match &event {
                    Payload::ApprovalRequested { .. } => panic!("forbidden call reached approval"),
                    Payload::ToolStarted { detail, .. } => started.push(detail.clone()),
                    Payload::ToolCompleted {
                        success, output, ..
                    } => {
                        assert!(!success);
                        refused.push(output.as_ref().expect("refusal reason").as_str().to_owned());
                    }
                    _ => {}
                }
                failed(event)
            })?;
            assert_eq!(started, labels);
            assert_eq!(refused, EXPECTED);
            Ok(())
        },
        Some(|messages| {
            let replies = messages
                .as_array()
                .expect("messages")
                .iter()
                .filter(|m| m["role"] == "tool")
                .map(|m| m["content"].as_str().expect("tool response"))
                .collect::<Vec<_>>();
            assert_eq!(replies, EXPECTED.map(|message| format!("Error: {message}")));
        }),
    )
}

fn check_scrubbed(output: &str) {
    let output = output.strip_prefix("Error: ").unwrap_or(output);
    assert!(output.starts_with("exit_code=7 elapsed_ms="));
    let (out, err) = output.split_once("\nstderr:\n").expect("stream separator");
    assert!(out.contains("safe stdout") && !out.contains("safe stderr"));
    assert!(err.contains("safe stderr") && !err.contains("safe stdout"));
    assert_eq!(out.matches("[redacted sensitive output]").count(), 1);
    assert_eq!(err.matches("[redacted sensitive output]").count(), 1);
    assert!(!output.contains("private-marker"));
}

#[test]
fn full_auto_scrubs_environment_and_both_streams_before_publication() -> Test {
    // Give only a private test runner these synthetic markers. Do not mutate
    // the test suite's shared environment or enumerate real variables.
    const UNLISTED: &str = "FLINT_FIXTURE_UNLISTED";
    const PRIVATE: &str = concat!("FLINT_FIXTURE_TO", "KEN");
    if std::env::var_os(UNLISTED).is_none() {
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "desktop::harness::shell_policy::full_auto_scrubs_environment_and_both_streams_before_publication"])
            .env(UNLISTED, "fixture")
            .env(PRIVATE, "fixture")
            .output()?;
        assert!(child.status.success());
        assert!(String::from_utf8(child.stdout)?.contains("1 passed"));
        return Ok(());
    }
    run(
        AgentMode::FullAuto,
        vec![json!({"program":PYTHON,"args":["check.py"]})],
        |root| {
            fs::write(
                root.join("check.py"),
                format!(
                    r#"import os, sys
assert os.environ.get('PATH')
assert all(name not in os.environ for name in ({UNLISTED:?}, {PRIVATE:?}))
print('safe stdout')
print('{PRIVATE}=private-marker')
print('safe stderr', file=sys.stderr)
print('{PRIVATE}=private-marker', file=sys.stderr)
sys.exit(7)
"#
                ),
            )?;
            Ok(())
        },
        |_, client, cursor| {
            let mut checked = false;
            workflow(client, cursor, |event| {
                if let Payload::ToolCompleted {
                    success, output, ..
                } = &event
                {
                    assert!(!success);
                    check_scrubbed(output.as_ref().expect("inline").as_str());
                    checked = true;
                }
                assert!(!matches!(event, Payload::ApprovalRequested { .. }));
                failed(event)
            })?;
            assert!(checked);
            Ok(())
        },
        Some(|messages| {
            let output = messages
                .as_array()
                .expect("messages")
                .last()
                .expect("tool result")["content"]
                .as_str()
                .expect("output");
            assert!(output.starts_with("Error:"));
            check_scrubbed(output);
        }),
    )
}

#[test]
fn timeout_and_session_cancel_reap_an_orphaned_descendant() -> Test {
    for cancel in [false, true] {
        let timeout = if cancel { 20 } else { 10 };
        let check: Option<fn(Value)> = if cancel {
            None
        } else {
            Some(|messages| {
                assert!(messages.to_string().contains("Tool timed out."));
            })
        };
        run(
            AgentMode::FullAuto,
            vec![json!({"program":PYTHON,"args":["leader.py"],"timeout_secs":timeout})],
            |root| {
                fs::write(
                    root.join("leader.py"),
                    r#"import subprocess, sys, time
subprocess.Popen([sys.executable, 'leaf.py'])
# Keep the leader alive until the descendant has completed startup. This keeps
# a slow Windows process launch from racing the command timeout.
deadline = time.monotonic() + 30
while time.monotonic() < deadline:
    try:
        with open('port') as ready:
            if ready.read().strip():
                break
    except FileNotFoundError:
        pass
    time.sleep(0.01)
"#,
                )?;
                // The leader exits after the descendant is ready. A loopback
                // bind is an observable resource held by the leaf, even if its
                // PID gets reused.
                fs::write(
                    root.join("leaf.py"),
                    r#"import os, socket, signal, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
sock = socket.socket()
sock.bind(('127.0.0.1', 0))
sock.listen()
with open('port.tmp', 'w') as f:
    f.write(str(sock.getsockname()[1]))
    f.flush()
    os.fsync(f.fileno())
os.replace('port.tmp', 'port')
time.sleep(30)
"#,
                )?;
                Ok(())
            },
            |root, client, cursor| {
                let start = Instant::now();
                let port = loop {
                    if let Some(port) = fs::read_to_string(root.join("port"))
                        .ok()
                        .and_then(|s| s.parse::<u16>().ok())
                    {
                        break port;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(30),
                        "descendant did not start"
                    );
                    thread::sleep(Duration::from_millis(10));
                };
                assert!(TcpListener::bind(("127.0.0.1", port)).is_err());
                if cancel {
                    client.command(&Command::Cancel {
                        session_id: cursor.session_id.clone(),
                        task_id: "shell".into(),
                    })?;
                }
                workflow(client, cursor, |event| {
                    assert!(!matches!(event, Payload::ApprovalRequested { .. }));
                    if cancel {
                        matches!(
                            event,
                            Payload::TaskStateChanged {
                                state: TaskState::Cancelled
                            }
                        )
                    } else {
                        failed(event)
                    }
                })?;
                assert!(start.elapsed() < Duration::from_secs(30));
                let release_deadline = Instant::now() + Duration::from_secs(5);
                let _released = loop {
                    match TcpListener::bind(("127.0.0.1", port)) {
                        Ok(listener) => break listener,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::AddrInUse
                                && Instant::now() < release_deadline =>
                        {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => return Err(error.into()),
                    }
                };
                Ok(())
            },
            check,
        )?;
    }
    Ok(())
}
