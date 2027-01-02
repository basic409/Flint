//! Production CLI and isolated desktop owner, with a loopback model fixture.
use super::*;
use crate::tests::{
    common::{git, init_repo},
    decisions::FailedDisclosure,
    parity::review_command,
};

fn rejected(server: &LocalHistoryServer, args: &[&str]) -> Result<String> {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_cli(
        args,
        Some(server.endpoint()),
        &mut io::empty(),
        false,
        &mut out,
        &mut err,
    );
    assert_eq!(code, ExitCode::FAILURE);
    assert!(out.is_empty());
    Ok(String::from_utf8(err)?)
}

#[test]
fn fork_uses_the_last_answered_turn_and_rejects_a_streaming_tip() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    let listener = configure(&server)?;
    let worker = thread::spawn(move || -> io::Result<_> {
        for n in 1..=2 {
            let delta = json!({"choices":[{"delta":{"content":format!("answer-{n}")}}]});
            let body = format!("data: {delta}\n\ndata: [DONE]\n\n");
            write!(
                request(&listener)?,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )?;
        }
        Ok(listener)
    });
    for prompt in ["first", "second"] {
        invoke(&server, &["send", "chat-1", "--text"], prompt)?;
    }
    let listener = worker.join().expect("loopback fixture")?;
    let fork = ["sessions", "fork", "chat-1", "--turn", "3", "--json"];
    assert!(rejected(&server, &fork)?.contains("已完成"));
    let child = query(
        &server,
        &[
            "sessions",
            "fork",
            "chat-1",
            "--title",
            "新方向",
            "--json",
            "--turn",
            "1",
        ],
    )?;
    assert_eq!(
        child,
        json!({"ok":true,"session_id":"chat-2","parent_session_id":"chat-1","forked_from_turn":1,"title":"新方向"})
    );
    let summary = query(&server, &["sessions", "show", "chat-2", "--json"])?;
    assert_eq!(summary["turns"].as_array().ok_or("turns")?.len(), 1);
    assert_eq!(summary["turns"][0]["user"], "first");

    let receipt = invoke(&server, &["send", "chat-1", "--detach"], "pending")?;
    let task: Value = serde_json::from_slice(&receipt)?;
    let _stream = request(&listener)?;
    assert!(rejected(&server, &fork)?.contains("已完成"));
    let table = String::from_utf8(invoke(&server, &fork[..3], "")?)?;
    assert!(table.starts_with("SESSION_ID\tPARENT_SESSION_ID\tFORKED_FROM_TURN\tTITLE\n"));
    assert!(table.contains("chat-3\tchat-1\t2\t"), "{table}");
    query(
        &server,
        &["cancel", "chat-1", task["task_id"].as_str().ok_or("task")?],
    )?;
    server.shutdown()?;
    Ok(())
}

#[test]
fn create_table_names_the_usable_session_and_short_local_branch() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = init_repo(temp.path())?;
    let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
    query(&server, &["add-workspace", repo.to_str().ok_or("path")?])?;
    let table = String::from_utf8(invoke(
        &server,
        &["worktrees", "create", "--workspace", "1"],
        "",
    )?)?;
    let mut rows = table.lines();
    assert_eq!(
        rows.next(),
        Some("SESSION_ID\tWORKSPACE_ID\tBRANCH\tBASE_COMMIT")
    );
    let fields: Vec<_> = rows.next().ok_or("missing checkout")?.split('\t').collect();
    let [id, "1", branch, base] = fields.as_slice() else {
        panic!("invalid checkout row")
    };
    assert!(rows.next().is_none() && branch.starts_with("flint/task-"));
    assert_eq!(git(&repo, &["rev-parse", branch])?, *base);
    assert_eq!(*base, git(&repo, &["rev-parse", "HEAD"])?);
    let summary = query(&server, &["sessions", "show", id, "--json"])?;
    assert_eq!(summary["session"]["session_id"], *id);
    server.shutdown()?;
    Ok(())
}

#[test]
fn isolated_checkout_preview_denial_and_single_approval_preserve_both_refs_until_apply()
-> Result<()> {
    for strategy in ["merge", "squash"] {
        let temp = tempfile::tempdir()?;
        let repo = init_repo(temp.path())?;
        let path = repo.to_str().ok_or("path")?;
        let base = git(&repo, &["rev-parse", "HEAD"])?;
        git(&repo, &["branch", "topic"])?;
        git(
            &repo,
            &["commit", "--no-gpg-sign", "--allow-empty", "-qm", "advance"],
        )?;
        let target = git(&repo, &["rev-parse", "HEAD"])?;
        let server = LocalHistoryServer::desktop(&temp.path().join("store"))?;
        let listener = configure(&server)?;
        query(&server, &["add-workspace", path])?;
        let created = query(
            &server,
            &[
                "worktrees",
                "create",
                "--workspace",
                path,
                "--title",
                "隔离工作",
                "--base",
                "topic",
                "--json",
            ],
        )?;
        assert_eq!(created["workspace_id"], 1);
        assert_eq!(created["base_commit"], base);
        let session = created["session_id"].as_str().ok_or("chat")?;
        let branch = created["branch"].as_str().ok_or("branch")?;
        assert!(branch.starts_with("flint/task-"));
        assert_eq!(git(&repo, &["rev-parse", branch])?, base);
        assert_eq!(
            query(&server, &["sessions", "show", session, "--json"])?["session"]["title"],
            "隔离工作"
        );
        let list = ["worktrees", "list", "--workspace", "1", "--json"];
        let initial = query(&server, &list)?;
        assert_eq!(initial["worktrees"][0]["branch"], branch);
        assert!(initial["worktrees"][0]["worktree_id"].is_null());

        let worker = thread::spawn(move || serve_edits(listener, &["feature.txt"]));
        let events = decode(&invoke(&server, &["send", session], "create file")?)?;
        worker.join().expect("loopback fixture")?;
        let turn = events.first().ok_or("turn")?.turn_id.as_str();
        let inventory = query(&server, &list)?;
        let id = inventory["worktrees"][0]["worktree_id"]
            .as_str()
            .ok_or("id")?;
        assert_eq!(id, format!("1:{session}:{turn}"));
        assert!(rejected(&server, &["worktrees", "merge", id, "--apply"])?.contains("未提交"));
        let (_, commit) = review_command(
            &server,
            &[
                "git",
                "commit",
                session,
                turn,
                "--message",
                "feature",
                "--approve",
            ],
            true,
        )?;
        let source = commit["head"].as_str().ok_or("commit")?;
        let mut args = vec!["worktrees", "merge", id, "--workspace", path, "--json"];
        if strategy == "squash" {
            args.extend(["--strategy", strategy]);
        }
        let snapshot = || -> Result<_> {
            Ok((
                git(&repo, &["show-ref"])?,
                std::fs::read(repo.join(".git/index"))?,
                git(&repo, &["count-objects", "-v"])?,
            ))
        };
        let before = snapshot()?;
        let preview = query(&server, &args)?;
        assert_eq!(preview["strategy"], strategy);
        assert_eq!(preview["target_branch"], "main");
        assert_eq!(preview["target_head"], target);
        assert_eq!(preview["stats"]["head"], source);
        assert_eq!(preview["stats"]["insertions"], 1);
        assert_eq!(preview["file_count"], 1);
        assert_eq!(preview["merge_check"], "Clean");
        assert_eq!(preview["dry_run"], true);
        assert_eq!(snapshot()?, before);

        args.push("--apply");
        // The forecast compares commits. The owner must independently
        // protect untracked files in the primary checkout before approval.
        let local = repo.join("local.txt");
        std::fs::write(&local, "keep")?;
        let message = rejected(&server, &args)?;
        assert!(message.contains("工作区有变更"), "{message}");
        assert!(!message.contains("GitApproval"));
        assert_eq!(std::fs::read_to_string(&local)?, "keep");
        assert_eq!(snapshot()?, before);
        std::fs::remove_file(local)?;

        let mut out = Vec::new();
        let code = run_cli(
            &args,
            Some(server.endpoint()),
            &mut io::empty(),
            false,
            &mut out,
            &mut FailedDisclosure,
        );
        assert_eq!(code, ExitCode::FAILURE);
        assert!(out.is_empty() && !repo.join("feature.txt").exists());
        assert_eq!(snapshot()?, before);
        let (approval, result) = review_command(&server, &args, true)?;
        assert_eq!(approval["operation"], "git_merge");
        assert_eq!(approval["arguments"][3], source);
        assert_eq!(approval["arguments"][5], target);
        assert_eq!(result["dry_run"], false);
        assert_eq!(result["head"], git(&repo, &["rev-parse", "HEAD"])?);
        let parents = git(&repo, &["show", "-s", "--format=%P", "HEAD"])?;
        assert_eq!(
            parents,
            if strategy == "merge" {
                format!("{target} {source}")
            } else {
                target
            }
        );
        assert_eq!(git(&repo, &["rev-parse", branch])?, source);
        assert_eq!(
            std::fs::read_to_string(repo.join("feature.txt"))?,
            "created"
        );
        server.shutdown()?;
    }
    Ok(())
}
