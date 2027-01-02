use super::*;
use std::{path::PathBuf, process::Command as Git};

#[path = "worktree/delivery.rs"]
mod delivery;

pub(super) fn git(root: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = Git::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Flint Dev",
            "-c",
            "user.email=flint-dev@local.invalid",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err("fixture Git failed".into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().into())
}

pub(super) fn fixture(root: &Path) -> Test {
    fixture_with_file(root, "AGENTS.md")
}

fn fixture_with_file(root: &Path, name: &str) -> Test {
    fs::create_dir(root)?;
    git(root, &["init", "--quiet", "-b", "main"])?;
    fs::write(root.join(name), "old rules")?;
    fs::write(root.join("src.txt"), "base\n")?;
    git(root, &["add", "--", name, "src.txt"])?;
    git(root, &["commit", "--no-gpg-sign", "-qm", "base"])?;
    fs::write(root.join("src.txt"), "未提交的修改\n")?;
    fs::write(root.join(name), "当前规则")?;
    fs::write(root.join(".gitignore"), "generated/\n")?;
    Ok(())
}

#[test]
fn desktop_git_turn_isolated_and_undo_reopens_only_its_original_branch() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("主 仓库");
    fixture(&root)?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[("create_file", json!({"path":"new.txt","text":"仅任务可见"}))]),
        );
        respond(&listener, &full_body());
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "edit", "新增文件"))?;
    let mut events = Vec::new();
    workflow(&mut client, &mut cursor, |payload| {
        if let Payload::WorktreeUpdated {
            path,
            branch,
            dirty,
        } = &payload
        {
            events.push((PathBuf::from(path), branch.to_owned(), *dirty));
        }
        completed(payload)
    })?;
    worker.join().expect("provider");
    assert!(
        !root.join("new.txt").exists(),
        "desktop wrote to the main checkout"
    );
    assert_eq!(fs::read_to_string(root.join("src.txt"))?, "未提交的修改\n");
    assert_eq!(git(&root, &["branch", "--show-current"])?, "main");
    let (checkout, branch, dirty) = events.last().ok_or("worktree not published")?;
    assert!(*dirty && branch.starts_with("flint/"));
    assert_eq!(git(checkout, &["branch", "--show-current"])?, *branch);
    assert_eq!(
        git(checkout, &["rev-parse", "HEAD"])?,
        git(&root, &["rev-parse", "HEAD"])?
    );
    assert_eq!(fs::read_to_string(checkout.join("src.txt"))?, "base\n");
    assert_eq!(fs::read_to_string(checkout.join("new.txt"))?, "仅任务可见");
    assert_eq!(fs::read_to_string(checkout.join("AGENTS.md"))?, "当前规则");
    assert_eq!(
        fs::read_to_string(checkout.join(".gitignore"))?,
        "generated/\n"
    );
    let changes = Command::Changes {
        session_id: session.clone(),
        before: None,
    };
    let check_page = |client: &mut LocalHistoryClient, undone: bool| -> Test {
        let Reply::Changes {
            files,
            worktrees: Some(trees),
            ..
        } = client.command(&changes)?
        else {
            panic!("changes")
        };
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "new.txt");
        assert_eq!(files[0].undone, undone);
        assert_eq!(trees.len(), 1);
        assert_eq!(trees[0].turn_id, "edit");
        assert_eq!(trees[0].verified, Some(true));
        assert_eq!(trees[0].branch, *branch);
        assert_eq!(Path::new(&trees[0].path), checkout);
        assert_eq!(trees[0].base_commit, git(&root, &["rev-parse", "HEAD"])?);
        Ok(())
    };
    check_page(&mut client, false)?;
    assert!(
        client
            .command(&Command::AddWorkspace {
                root_path: checkout.to_string_lossy().into_owned()
            })
            .is_err()
    );
    drop(client);
    server.shutdown()?;

    fs::write(root.join("new.txt"), "主目录同名文件")?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let undo = Command::Undo {
        session_id: session.clone(),
        turn_id: "edit".into(),
    };
    check_page(&mut client, false)?;
    git(checkout, &["switch", "-qc", "unrelated"])?;
    let Reply::Changes {
        worktrees: Some(trees),
        ..
    } = client.command(&changes)?
    else {
        panic!("expected recorded checkout")
    };
    assert_eq!(trees[0].verified, Some(false));
    let inspect = Command::CheckWorktree {
        session_id: session.clone(),
        turn_id: "edit".into(),
    };
    assert!(client.command(&inspect).is_err());
    assert!(client.command(&undo).is_err());
    assert_eq!(git(checkout, &["branch", "--show-current"])?, "unrelated");
    assert!(checkout.join("new.txt").exists());
    git(checkout, &["switch", "-q", branch])?;
    client.command(&undo)?;
    check_page(&mut client, true)?;
    assert!(client.command(&inspect).is_err());
    assert!(!checkout.join("new.txt").exists());
    assert_eq!(fs::read_to_string(root.join("new.txt"))?, "主目录同名文件");
    assert_eq!(fs::read_to_string(root.join("src.txt"))?, "未提交的修改\n");
    assert_eq!(fs::read_to_string(checkout.join("AGENTS.md"))?, "当前规则");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn changing_the_branch_during_approval_invalidates_the_request_and_stops_the_turn() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("workspace");
    fixture(&root)?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[("delete_file", json!({"path":"src.txt"}))]),
        );
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    client.command(&send(&session, "remove", "删除"))?;
    let mut tree = None;
    let mut request = None;
    workflow(&mut client, &mut cursor, |event| match event {
        Payload::WorktreeUpdated { path, .. } => {
            tree = Some(PathBuf::from(path));
            false
        }
        Payload::ApprovalRequested {
            request_id,
            operation,
            target,
            ..
        } => {
            assert_eq!(operation, "delete_file");
            request = Some((request_id, PathBuf::from(target)));
            true
        }
        _ => false,
    })?;
    worker.join().expect("provider");
    let checkout = tree.ok_or("no checkout")?;
    let (id, target) = request.ok_or("no approval")?;
    assert!(
        client
            .command(&Command::CheckWorktree {
                session_id: session.clone(),
                turn_id: "remove".into(),
            })
            .is_err()
    );
    assert_eq!(
        target.canonicalize()?,
        checkout.join("src.txt").canonicalize()?
    );
    git(&checkout, &["switch", "-qc", "reviewer"])?;
    client.command(&Command::Control {
        session_id: session.clone(),
        command: BackendControl::Reply {
            task_id: "remove".into(),
            request_id: id.clone(),
            approved: true,
        },
    })?;
    let mut revoked = false;
    let mut mismatch = false;
    workflow(&mut client, &mut cursor, |event| {
        match event {
            Payload::ApprovalResolved {
                request_id,
                approved,
            } => revoked = request_id == id && !approved,
            Payload::Error { code, .. } => mismatch |= code == "checkout_mismatch",
            Payload::TaskStateChanged {
                state: TaskState::Failed,
            } => return true,
            _ => (),
        }
        false
    })?;
    assert!(revoked && mismatch);
    assert_eq!(fs::read_to_string(checkout.join("src.txt"))?, "base\n");
    assert_eq!(fs::read_to_string(root.join("src.txt"))?, "未提交的修改\n");
    assert_eq!(git(&checkout, &["branch", "--show-current"])?, "reviewer");
    drop(client);
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    assert_ne!(
        db.permission_request(&id)?.ok_or("no audit")?.state,
        flint_storage::PermissionRequestState::Consumed
    );
    Ok(())
}

#[test]
fn git_marker_lost_while_awaiting_model_never_enables_direct_edits() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fixture(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("loopback");
        read_request(&mut stream);
        fs::rename(root.join(".git"), root.join("moved")).expect("move fixture marker");
        reply_sse(
            &mut stream,
            &calls(&[("create_file", json!({"path":"unexpected","text":"no"}))]),
        );
        root
    });
    client.command(&send(&session, "lost", "edit"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    let mut mismatch = false;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::ToolStarted { .. } | Payload::WorktreeUpdated { .. }
        ));
        if let Payload::Error { code, .. } = &event {
            mismatch |= code == "checkout_mismatch";
        }
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert!(mismatch);
    assert!(!worker.join().expect("provider").join("unexpected").exists());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn replacing_project_at_same_path_during_model_wait_stops_before_dispatch() -> Test {
    for use_git in [false, true] {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        let create = move |path: &Path| -> Test {
            if use_git {
                fixture(path)
            } else {
                Ok(fs::create_dir(path)?)
            }
        };
        create(&root)?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let session = workspace(&mut client, &root, &listener)?;
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("loopback");
            read_request(&mut stream);
            fs::rename(&root, root.with_file_name("original")).expect("move fixture");
            create(&root).expect("second fixture");
            reply_sse(
                &mut stream,
                &calls(&[("create_file", json!({"path":"unexpected","text":"no"}))]),
            );
            root
        });
        client.command(&send(&session, "changed", "edit"))?;
        let mut cursor = SessionCursor {
            session_id: session,
            after: None,
        };
        let mut mismatch = false;
        workflow(&mut client, &mut cursor, |event| {
            assert!(!matches!(
                event,
                Payload::ToolStarted { .. } | Payload::WorktreeUpdated { .. }
            ));
            if let Payload::Error { code, .. } = &event {
                mismatch |= code == "checkout_mismatch";
            }
            matches!(
                event,
                Payload::TaskStateChanged {
                    state: TaskState::Failed
                }
            )
        })?;
        assert!(mismatch);
        assert!(!worker.join().expect("provider").join("unexpected").exists());
        assert!(!temp.path().join("FlintWorktrees").exists());
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}

#[test]
fn check_worktree_compares_only_the_selected_turn_and_preserves_external_edits() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("主 仓库");
    fixture(&root)?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let worker = thread::spawn(move || {
        for turn in ["first", "second"] {
            respond(
                &listener,
                &calls(&[
                    ("create_file", json!({"path":"a.txt","text":turn})),
                    ("create_file", json!({"path":"中文.txt","text":"未改"})),
                ]),
            );
            respond(&listener, &full_body());
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for turn in ["first", "second"] {
        client.command(&send(&session, turn, "edit"))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    worker.join().expect("provider");
    let changes = Command::Changes {
        session_id: session.clone(),
        before: None,
    };
    let Reply::Changes {
        worktrees: Some(trees),
        ..
    } = client.command(&changes)?
    else {
        panic!("missing worktrees")
    };
    assert_eq!(trees.len(), 2);
    let first = Path::new(&trees[1].path);
    let second = Path::new(&trees[0].path);
    fs::write(first.join("a.txt"), "人工修改")?;
    fs::write(first.join("extra.txt"), "未登记")?;
    fs::write(root.join("a.txt"), "主目录同名文件")?;
    let Reply::Changes {
        worktrees: Some(page),
        ..
    } = client.command(&changes)?
    else {
        panic!("missing worktrees")
    };
    assert_eq!(page[0].verified, Some(true));
    assert_eq!(page[1].verified, None);
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let request = serde_json::to_vec(
        &json!({"type":"CheckWorktree","session_id":session,"turn_id":"first"}),
    )?;
    let checked: Value = serde_json::from_slice(&client.query(&request)?)?;
    assert_eq!(
        checked["files"],
        json!([
            {"path":"a.txt","matches":false}, {"path":"中文.txt","matches":true}
        ])
    );
    assert_eq!(checked["number"], 1);
    assert_eq!(checked["session_id"], session);
    assert_eq!(checked["worktree"]["verified"], true);
    assert_eq!(checked["worktree"]["turn_id"], "first");
    assert_eq!(checked["worktree"]["path"], trees[1].path);
    assert_eq!(checked["worktree"]["branch"], trees[1].branch);
    assert_eq!(checked["worktree"]["base_commit"], trees[1].base_commit);
    let inspect = |turn: &str| Command::CheckWorktree {
        session_id: session.clone(),
        turn_id: turn.into(),
    };
    assert!(client.command(&inspect("missing")).is_err());
    let Reply::WorktreeCheck { number, files, .. } = client.command(&inspect("second"))? else {
        panic!("expected check")
    };
    assert_eq!(number, 2);
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|file| file.matches));
    assert!(
        client
            .command(&Command::Undo {
                session_id: session.clone(),
                turn_id: "first".into(),
            })
            .is_err()
    );
    assert_eq!(fs::read_to_string(first.join("a.txt"))?, "人工修改");
    assert_eq!(fs::read_to_string(first.join("extra.txt"))?, "未登记");
    assert_eq!(fs::read_to_string(second.join("a.txt"))?, "second");
    assert_eq!(fs::read_to_string(root.join("a.txt"))?, "主目录同名文件");
    fs::rename(second.join("中文.txt"), second.join("saved.txt"))?;
    let Reply::WorktreeCheck { files, .. } = client.command(&inspect("second"))? else {
        panic!("expected missing file check")
    };
    assert!(files[0].matches && !files[1].matches);
    fs::write(second.join("中文.txt"), "未改")?;
    let Reply::WorktreeCheck { files, .. } = client.command(&inspect("second"))? else {
        panic!("expected replacement check")
    };
    assert!(
        !files[1].matches,
        "identical bytes cannot replace file identity"
    );
    assert_eq!(fs::read_to_string(second.join("saved.txt"))?, "未改");
    assert!(git(&root, &["diff", "--cached", "--name-only"])?.is_empty());
    assert!(git(first, &["diff", "--cached", "--name-only"])?.is_empty());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn separate_turns_keep_their_own_edits_and_reject_an_advanced_base() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fixture(&root)?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    let turns = ["first", "second"];
    let worker = thread::spawn(move || {
        for turn in turns {
            respond(
                &listener,
                &calls(&[("create_file", json!({"path":"same.txt","text":turn}))]),
            );
            respond(&listener, &full_body());
        }
    });
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    for turn in turns {
        client.command(&send(&session, turn, "edit"))?;
        workflow(&mut client, &mut cursor, completed)?;
    }
    worker.join().expect("provider");
    let Reply::Changes {
        files,
        worktrees: Some(trees),
        ..
    } = client.command(&Command::Changes {
        session_id: session.clone(),
        before: None,
    })?
    else {
        panic!("changes")
    };
    assert_eq!(files.len(), 2);
    assert_eq!(trees.len(), 2);
    assert_ne!(trees[0].path, trees[1].path);
    assert_ne!(trees[0].branch, trees[1].branch);
    assert_eq!(trees[0].verified, Some(true));
    assert_eq!(trees[1].verified, None);
    for (tree, turn) in trees.iter().zip(turns.iter().rev()) {
        assert_eq!(&tree.turn_id, turn);
        assert_eq!(
            fs::read_to_string(Path::new(&tree.path).join("same.txt"))?,
            *turn
        );
    }
    let undo = |turn: &str| Command::Undo {
        session_id: session.clone(),
        turn_id: turn.into(),
    };
    let first = Path::new(&trees[1].path);
    git(
        first,
        &["commit", "--allow-empty", "--no-gpg-sign", "-qm", "review"],
    )?;
    assert!(
        client
            .command(&Command::CheckWorktree {
                session_id: session.clone(),
                turn_id: "first".into(),
            })
            .is_err()
    );
    assert!(client.command(&undo("first")).is_err());
    client.command(&undo("second"))?;
    assert_eq!(fs::read_to_string(first.join("same.txt"))?, "first");
    assert!(!Path::new(&trees[0].path).join("same.txt").exists());
    assert!(!root.join("same.txt").exists());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[cfg(windows)]
#[test]
fn delegated_edits_and_both_verification_programs_use_the_same_checkout() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("工作区");
    fixture(&root)?;
    fs::write(root.join("src.rs"), "uncommitted, not valid Rust")?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, &root, &listener)?;
    client.command(&model("p", "planner", true))?;
    client.command(&route(Some(reference("p", "planner"))))?;
    drop(client);
    server.shutdown()?;
    verification::install(&store, &root)?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[(
                "delegate_task",
                json!({"description":"create","paths":["src.rs"]}),
            )]),
        );
        respond(
            &listener,
            &calls(&[(
                "create_file",
                json!({"path":"src.rs","text":"pub const VALUE: u8 = 2;"}),
            )]),
        );
        respond(&listener, &full_body());
        respond(&listener, &full_body());
    });
    client.command(&orchestrate(&session, "verify", "build and test"))?;
    let mut cursor = SessionCursor {
        session_id: session.clone(),
        after: None,
    };
    let mut checkout = None;
    for check in ["build", "test"] {
        let mut pending = None;
        workflow(&mut client, &mut cursor, |event| match event {
            Payload::WorktreeUpdated { path, .. } => {
                checkout = Some(PathBuf::from(path).canonicalize().expect("checkout"));
                false
            }
            Payload::ApprovalRequested {
                operation,
                arguments,
                request_id,
                ..
            } => {
                assert_eq!(operation, check);
                assert_eq!(arguments.len(), 1);
                assert_eq!(Some(Path::new(&arguments[0])), checkout.as_deref());
                pending = Some(request_id);
                true
            }
            Payload::TextDelta { .. } => panic!("unverified answer"),
            _ => false,
        })?;
        client.command(&Command::Control {
            session_id: session.clone(),
            command: BackendControl::Reply {
                task_id: "verify".into(),
                request_id: pending.ok_or("missing verification request")?,
                approved: true,
            },
        })?;
    }
    workflow(&mut client, &mut cursor, completed)?;
    worker.join().expect("provider");
    drop(client);
    server.shutdown()?;
    let tree = checkout.ok_or("missing checkout")?;
    assert_eq!(
        fs::read_to_string(tree.join("src.rs"))?,
        "pub const VALUE: u8 = 2;"
    );
    assert_eq!(
        fs::read_to_string(root.join("src.rs"))?,
        "uncommitted, not valid Rust"
    );
    let db = flint_storage::History::read_only(&store)?;
    let run = db
        .stop_hook_run(&format!("{session}:verify"))?
        .ok_or("no Stop Hook evidence")?;
    assert_eq!(run.state, flint_storage::StopHookRunState::Passed);
    assert_eq!(run.checks[1].exit_code, Some(0));
    assert_eq!(run.checks[2].exit_code, Some(0));
    Ok(())
}
