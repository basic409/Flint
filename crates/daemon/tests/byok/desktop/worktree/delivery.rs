use super::*;

fn request(
    client: &mut LocalHistoryClient,
    command: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(
        &client.query(&serde_json::to_vec(&command)?)?,
    )?)
}

fn decide(
    client: &mut LocalHistoryClient,
    prompt: &Value,
    approve: bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    assert_eq!(prompt["type"], "GitApproval");
    request(
        client,
        json!({"type":"ResolveGit", "request_id":prompt["request_id"], "approved":approve}),
    )
}

fn edit(
    root: &Path,
    store: &Path,
) -> Result<(LocalHistoryServer, LocalHistoryClient, PathBuf), Box<dyn std::error::Error>> {
    fixture_with_file(root, "NOTES.md")?;
    let server = LocalHistoryServer::desktop(store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let session = workspace(&mut client, root, &listener)?;
    let worker = thread::spawn(move || {
        respond(
            &listener,
            &calls(&[(
                "create_file",
                json!({"path":"新增.txt","text":"隔离变更\n"}),
            )]),
        );
        respond(&listener, &full_body());
    });
    client.command(&send(&session, "edit", "新增文件"))?;
    let mut cursor = SessionCursor {
        session_id: session,
        after: None,
    };
    let mut checkout = None;
    workflow(&mut client, &mut cursor, |payload| {
        if let Payload::WorktreeUpdated { ref path, .. } = payload {
            checkout = Some(PathBuf::from(path));
        }
        completed(payload)
    })?;
    worker.join().expect("provider");
    Ok((server, client, checkout.ok_or("no checkout")?))
}

fn action(name: &str) -> Value {
    json!({"type":name,"session_id":"chat-1","turn_id":"edit"})
}

#[test]
fn committed_turn_reopens_at_reviewed_tip_and_only_fast_forwards_clean_main() -> Test {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("主 仓库");
    let store = temp.path().join("store");
    let (server, mut client, checkout) = edit(&repo, &store)?;
    let base = git(&repo, &["rev-parse", "HEAD"])?;
    let summary = action("WorktreeSummary");
    let initial = request(&mut client, summary.clone())?;
    assert_eq!(initial["files_changed"], 1);
    assert_eq!(initial["dirty"], true);
    let mut commit = action("WorktreeCommit");
    commit["message"] = json!("审阅后的提交");
    let prompt = request(&mut client, commit)?;
    let reply = decide(&mut client, &prompt, true)?;
    assert_eq!(reply["type"], "GitResult");
    assert!(decide(&mut client, &prompt, true).is_err());
    let head = git(&checkout, &["rev-parse", "HEAD"])?;
    assert_ne!(head, base);
    assert_eq!(
        git(
            &checkout,
            &[
                "-c",
                "core.quotePath=false",
                "diff",
                "--name-only",
                &base,
                &head
            ]
        )?,
        "新增.txt"
    );
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let current = request(&mut client, summary.clone())?;
    assert_eq!(current["head"], head);
    assert_eq!(current["base_commit"], base);
    assert_eq!(
        current["commits"],
        json!([{"hash":head,"subject":"审阅后的提交"}])
    );
    assert_eq!(current["dirty"], false);
    let mut merge = action("WorktreeMerge");
    merge["target_branch"] = json!("main");
    assert!(request(&mut client, merge.clone()).is_err());
    assert_eq!(fs::read_to_string(repo.join("src.txt"))?, "未提交的修改\n");
    git(&repo, &["restore", "--", "src.txt", "NOTES.md"])?;
    fs::remove_file(repo.join(".gitignore"))?;
    assert_eq!(
        request(&mut client, summary.clone())?["can_fast_forward"],
        true
    );
    let prompt = request(&mut client, merge.clone())?;
    fs::write(repo.join("新增.txt"), "保护")?;
    assert!(decide(&mut client, &prompt, true).is_err());
    assert_eq!(fs::read_to_string(repo.join("新增.txt"))?, "保护");
    fs::remove_file(repo.join("新增.txt"))?;
    let prompt = request(&mut client, merge)?;
    assert_eq!(decide(&mut client, &prompt, true)?["head"], head);
    assert_eq!(fs::read_to_string(repo.join("新增.txt"))?, "隔离变更\n");
    assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, head);
    let mut discard = action("WorktreeDiscard");
    discard["confirm"] = json!(false);
    assert!(request(&mut client, discard.clone()).is_err());
    discard["confirm"] = json!(true);
    let prompt = request(&mut client, discard.clone())?;
    decide(&mut client, &prompt, false)?;
    assert!(checkout.exists());
    let prompt = request(&mut client, discard)?;
    decide(&mut client, &prompt, true)?;
    assert!(!checkout.exists());
    assert!(git(&repo, &["branch", "--list", "flint/*"])?.is_empty());
    assert!(request(&mut client, summary).is_err());
    assert!(request(&mut client, action("Undo")).is_err());
    assert!(repo.join("新增.txt").is_file());
    drop(client);
    server.shutdown()?;
    Ok(())
}

fn register(client: &mut LocalHistoryClient, root: &Path) -> Test {
    let reply = request(client, json!({"type":"AddWorkspace","root_path":root}))?;
    assert_eq!(reply["workspace"]["workspace_id"], 1);
    Ok(())
}

#[test]
fn switch_is_local_single_use_and_bound_to_the_live_connection() -> Test {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("project");
    fixture_with_file(&repo, "NOTES.md")?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    register(&mut client, &repo)?;
    let switch = |name: &str, create: bool| json!({"type":"GitSwitchBranch","workspace_id":1,"branch":name,"create":create});
    let create = switch("topic/工作", true);
    assert!(request(&mut client, create.clone()).is_err());
    git(&repo, &["restore", "--", "src.txt", "NOTES.md"])?;
    fs::remove_file(repo.join(".gitignore"))?;
    for invalid in [
        "--force",
        "../main",
        "flint/task",
        "HEAD",
        "@{-1}",
        "refs/../heads",
    ] {
        assert!(request(&mut client, switch(invalid, true)).is_err());
    }
    let proposal = request(&mut client, create.clone())?;
    let mut other = LocalHistoryClient::connect(server.endpoint())?;
    assert!(decide(&mut other, &proposal, true).is_err());
    drop(client);
    assert!(decide(&mut other, &proposal, true).is_err());
    assert_eq!(git(&repo, &["branch", "--show-current"])?, "main");
    let prompt = request(&mut other, create.clone())?;
    decide(&mut other, &prompt, true)?;
    assert_eq!(git(&repo, &["branch", "--show-current"])?, "topic/工作");
    assert!(request(&mut other, create).is_err());
    let prompt = request(&mut other, switch("main", false))?;
    decide(&mut other, &prompt, true)?;
    assert_eq!(git(&repo, &["branch", "--show-current"])?, "main");
    let prompt = request(&mut other, switch("topic/工作", false))?;
    git(
        &repo,
        &["commit", "--allow-empty", "--no-gpg-sign", "-qm", "changed"],
    )?;
    assert!(decide(&mut other, &prompt, true).is_err());
    assert_eq!(git(&repo, &["branch", "--show-current"])?, "main");
    let pending = request(&mut other, switch("topic/工作", false))?;
    drop(other);
    server.shutdown()?;
    let db = flint_storage::History::read_only(&store)?;
    for item in [&proposal, &prompt, &pending] {
        let id = item["request_id"].as_str().ok_or("missing id")?;
        assert_eq!(
            db.permission_request(id)?.ok_or("missing request")?.state,
            flint_storage::PermissionRequestState::Denied
        );
    }
    Ok(())
}

#[test]
fn unmerged_discard_requires_an_unchanged_review_and_snapshots_dirty_bytes() -> Test {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("workspace");
    let store = temp.path().join("store");
    let (server, mut client, checkout) = edit(&repo, &store)?;
    let mut discard = action("WorktreeDiscard");
    discard["confirm"] = json!(true);
    let mut commit = action("WorktreeCommit");
    commit["message"] = json!("检查");
    let prompt = request(&mut client, commit.clone())?;
    fs::write(checkout.join("outside.txt"), "人工添加")?;
    assert!(decide(&mut client, &prompt, true).is_err());
    assert!(request(&mut client, discard.clone()).is_err());
    fs::remove_file(checkout.join("outside.txt"))?;
    fs::create_dir(checkout.join("generated"))?;
    fs::write(checkout.join("generated/temp"), "ignored")?;
    assert!(request(&mut client, discard.clone()).is_err());
    fs::remove_file(checkout.join("generated/temp"))?;
    fs::remove_dir(checkout.join("generated"))?;
    git(
        &checkout,
        &["update-index", "--assume-unchanged", "src.txt"],
    )?;
    fs::write(checkout.join("src.txt"), "暂未显示的人工编辑")?;
    assert!(request(&mut client, discard.clone()).is_err());
    assert_eq!(
        fs::read_to_string(checkout.join("src.txt"))?,
        "暂未显示的人工编辑"
    );
    git(
        &checkout,
        &["update-index", "--no-assume-unchanged", "src.txt"],
    )?;
    git(&checkout, &["restore", "--", "src.txt"])?;
    fs::write(checkout.join("NOTES.md"), "暂存修改")?;
    git(&checkout, &["add", "--", "NOTES.md"])?;
    assert!(request(&mut client, commit).is_err());
    git(
        &checkout,
        &["restore", "--staged", "--worktree", "--", "NOTES.md"],
    )?;
    let prompt = request(&mut client, discard.clone())?;
    fs::write(checkout.join("NOTES.md"), "外部修改")?;
    assert!(decide(&mut client, &prompt, true).is_err());
    assert!(checkout.exists());
    git(&checkout, &["restore", "--", "NOTES.md"])?;
    let prompt = request(&mut client, discard)?;
    decide(&mut client, &prompt, true)?;
    assert!(!checkout.exists());
    assert_eq!(fs::read_to_string(repo.join("NOTES.md"))?, "当前规则");
    let db = flint_storage::History::read_only(&store)?;
    let id = prompt["request_id"].as_str().ok_or("missing id")?;
    let snapshot = db.snapshot(id)?.ok_or("missing snapshot")?;
    assert!(snapshot.files.iter().any(|f|Path::new(&f.path).ends_with("新增.txt") &&
        matches!(&f.content,flint_storage::StoredBytes::Inline(bytes) if bytes=="隔离变更\n".as_bytes())));
    assert_eq!(
        git(
            &repo,
            &[
                "rev-parse",
                &format!("refs/flint/recovery/{}", id.trim_start_matches("git:"))
            ]
        )?,
        git(&repo, &["rev-parse", "HEAD"])?
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn local_catalog_and_denied_publication_never_contact_an_endpoint() -> Test {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("workspace");
    fixture_with_file(&repo, "NOTES.md")?;
    let base = git(&repo, &["rev-parse", "HEAD"])?;
    git(&repo, &["update-ref", "refs/remotes/origin/main", &base])?;
    git(
        &repo,
        &[
            "commit",
            "--no-gpg-sign",
            "--allow-empty",
            "-qm",
            "本地提交",
        ],
    )?;
    let tip = git(&repo, &["rev-parse", "HEAD"])?;
    let hidden = concat!(
        "https://",
        "fix",
        "ture",
        "@",
        "example.invalid/team/repo?omit=yes"
    );
    for (key, value) in [
        ("remote.origin.url", hidden),
        ("remote.origin.pushurl", "git@example.invalid:team/repo"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/main"),
    ] {
        git(&repo, &["config", "--local", key, value])?;
    }
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    register(&mut client, &repo)?;
    let branches = request(&mut client, json!({"type":"GitBranches","workspace_id":1}))?;
    let local = &branches["branches"][0];
    assert_eq!(local["name"], "main");
    assert_eq!(local["current"], true);
    assert_eq!(local["ahead"], 1);
    assert_eq!(local["behind"], 0);
    assert_eq!(local["upstream"], "origin/main");
    assert_eq!(branches["branches"][1]["remote"], true);
    let urls = request(&mut client, json!({"type":"GitRemotes","workspace_id":1}))?;
    assert_eq!(
        urls["remotes"],
        json!([{"name":"origin","url":"https://example.invalid/team/repo","push_url":"ssh://example.invalid/team/repo"}])
    );
    let proposal = json!({"type":"GitPush","workspace_id":1,"remote":"origin","source_branch":"main","target_branch":"main"});
    let prompt = request(&mut client, proposal.clone())?;
    assert_eq!(prompt["operation"], "git_push");
    assert_eq!(prompt["target"], "ssh://example.invalid/team/repo");
    assert_eq!(
        prompt["arguments"],
        json!(["origin", "main", "main", base, tip])
    );
    assert_eq!(
        prompt["commits"],
        json!([{"hash":tip,"subject":"本地提交"}])
    );
    let id = prompt["request_id"].as_str().ok_or("missing request")?;
    decide(&mut client, &prompt, false)?;
    assert!(decide(&mut client, &prompt, true).is_err());
    let mut invalid = proposal.clone();
    invalid["force"] = json!(true);
    assert!(request(&mut client, invalid).is_err());
    git(
        &repo,
        &["config", "--local", "--unset", "remote.origin.pushurl"],
    )?;
    assert!(request(&mut client, proposal).is_err());
    drop(client);
    server.shutdown()?;
    let saved = flint_storage::History::read_only(&store)?
        .permission_request(id)?
        .ok_or("missing audit")?;
    assert_eq!(saved.state, flint_storage::PermissionRequestState::Denied);
    assert!(!saved.target.contains("fixture"));
    assert!(
        saved
            .arguments
            .iter()
            .any(|v| v.contains(&tip) && v.ends_with("本地提交"))
    );
    Ok(())
}

#[test]
fn merge_back_rechecks_both_checkouts_and_refs_before_publishing() -> Test {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("repo");
    let store = temp.path().join("store");
    let (server, mut client, checkout) = edit(&repo, &store)?;
    git(&repo, &["restore", "--", "src.txt", "NOTES.md"])?;
    fs::remove_file(repo.join(".gitignore"))?;
    fs::remove_file(checkout.join(".gitignore"))?;
    let mut commit = action("WorktreeCommit");
    commit["message"] = json!("新增文件");
    let prompt = request(&mut client, commit)?;
    let source = decide(&mut client, &prompt, true)?["head"].clone();
    let target = git(&repo, &["rev-parse", "HEAD"])?;
    git(&repo, &["branch", "topic"])?;
    let mut merge = action("MergeWorktreeBack");
    merge["workspace_id"] = json!(1);
    merge["strategy"] = json!("Squash");
    merge["target_branch"] = json!("main");
    merge["target_head"] = json!(target);
    merge["source_head"] = source;
    for (field, value) in [
        ("source_head", json!(target)),
        ("target_head", merge["source_head"].clone()),
        ("workspace_id", json!(2)),
        ("turn_id", json!("unknown")),
        ("target_branch", json!("../main")),
    ] {
        let mut invalid = merge.clone();
        invalid[field] = value;
        assert!(request(&mut client, invalid).is_err(), "{field}");
    }

    let prompt = request(&mut client, merge.clone())?;
    let usage = serde_json::from_value(json!({
        "request_id":"second","provider":"p","model":"local","role":"Executor","confidence":"Unknown"
    }))?;
    let mut db = flint_storage::History::open(&store)?;
    let writer = db.start_streamed_ask("chat-1", "second", "next", "new task", &usage, 3)?;
    assert!(decide(&mut client, &prompt, true).is_err());
    writer.finish(flint_storage::AskOutcome::Cancelled, 4)?;
    assert!(decide(&mut client, &prompt, true).is_err());

    let prompt = request(&mut client, merge.clone())?;
    fs::write(checkout.join("other.txt"), "keep")?;
    assert!(decide(&mut client, &prompt, true).is_err());
    assert_eq!(fs::read_to_string(checkout.join("other.txt"))?, "keep");
    fs::remove_file(checkout.join("other.txt"))?;

    let prompt = request(&mut client, merge.clone())?;
    let lock = repo.join(".git/index.lock");
    fs::write(&lock, "held")?;
    assert!(decide(&mut client, &prompt, true).is_err());
    assert_eq!(fs::read_to_string(&lock)?, "held");
    fs::remove_file(lock)?;
    assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, target);
    assert!(!repo.join("新增.txt").exists());

    let prompt = request(&mut client, merge.clone())?;
    let exclude = repo.join(".git/info/exclude");
    fs::create_dir_all(repo.join(".git/info"))?;
    fs::write(&exclude, "新增.txt\n")?;
    fs::write(repo.join("新增.txt"), "local ignored file")?;
    assert!(git(&repo, &["status", "--porcelain"])?.is_empty());
    assert!(decide(&mut client, &prompt, true).is_err());
    assert_eq!(
        fs::read_to_string(repo.join("新增.txt"))?,
        "local ignored file"
    );
    assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, target);
    fs::remove_file(repo.join("新增.txt"))?;
    fs::remove_file(exclude)?;

    let prompt = request(&mut client, merge.clone())?;
    fs::write(repo.join("新增.txt"), "main version\n")?;
    git(&repo, &["add", "--", "新增.txt"])?;
    git(&repo, &["commit", "--no-gpg-sign", "-qm", "conflict"])?;
    let moved = git(&repo, &["rev-parse", "HEAD"])?;
    assert!(decide(&mut client, &prompt, true).is_err());
    merge["target_head"] = json!(moved);
    assert!(request(&mut client, merge.clone()).is_err());
    assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, moved);
    assert_eq!(fs::read_to_string(repo.join("新增.txt"))?, "main version\n");
    for marker in [
        "MERGE_HEAD",
        "MERGE_MSG",
        "SQUASH_MSG",
        "index.lock",
        "HEAD.lock",
    ] {
        assert!(!repo.join(".git").join(marker).exists(), "{marker}");
    }

    merge["target_head"] = json!(target);
    merge["target_branch"] = json!("topic");
    let prompt = request(&mut client, merge.clone())?;
    fs::write(repo.join("src.txt"), "dirty")?;
    assert!(decide(&mut client, &prompt, true).is_err());
    assert!(request(&mut client, merge.clone()).is_err());
    assert_eq!(git(&repo, &["rev-parse", "topic"])?, target);
    git(&repo, &["restore", "--", "src.txt"])?;
    git(&repo, &["update-index", "--assume-unchanged", "src.txt"])?;
    assert!(request(&mut client, merge.clone()).is_err());
    git(&repo, &["update-index", "--no-assume-unchanged", "src.txt"])?;
    let prompt = request(&mut client, merge)?;
    let result = decide(&mut client, &prompt, true)?;
    assert_eq!(git(&repo, &["rev-parse", "topic"])?, result["head"]);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, moved);
    assert_eq!(fs::read_to_string(repo.join("新增.txt"))?, "main version\n");
    assert!(git(&repo, &["status", "--porcelain"])?.is_empty());
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn isolated_chat_rolls_back_checkout_and_reservation_on_rule_sync_failure() -> Test {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("repo");
    fixture_with_file(&repo, "NOTES.md")?;
    let store = temp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    register(&mut client, &repo)?;
    let create = json!({"type":"CreateWorktreeSession","workspace_id":1});
    let initial = git(&repo, &["worktree", "list", "--porcelain"])?;
    fs::write(repo.join(".gitignore"), vec![b'a'; 1024 * 1024])?;
    assert!(request(&mut client, create.clone()).is_err());
    assert_eq!(git(&repo, &["worktree", "list", "--porcelain"])?, initial);
    assert!(git(&repo, &["branch", "--list", "flint/*"])?.is_empty());
    assert_eq!(fs::read_dir(temp.path().join("FlintWorktrees"))?.count(), 0);
    let db = flint_storage::History::read_only(&store)?;
    assert!(
        db.workspace_checkouts(1, repo.canonicalize()?.to_str().ok_or("repo")?, None, None)?
            .0
            .is_empty()
    );
    fs::remove_file(repo.join(".gitignore"))?;
    assert_eq!(request(&mut client, create)?["type"], "Created");
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn isolated_chat_claims_its_original_checkout_and_merges_only_after_review() -> Test {
    for strategy in ["Squash", "Merge"] {
        let temp = tempfile::tempdir()?;
        let repo = temp.path().join("repo");
        fixture_with_file(&repo, "NOTES.md")?;
        git(&repo, &["restore", "--", "src.txt", "NOTES.md"])?;
        fs::remove_file(repo.join(".gitignore"))?;
        git(&repo, &["branch", "topic"])?;
        let store = temp.path().join("store");
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        workspace(&mut client, &repo, &listener)?;
        let list = json!({"type":"ListWorkspaceWorktrees","workspace_id":1});
        for invalid in [
            "--no-track",
            "../main",
            "main\n--force",
            "flint/task-bad",
            "HEAD",
            "main.lock",
        ] {
            assert!(
                request(
                    &mut client,
                    json!({"type":"CreateWorktreeSession","workspace_id":1,"base_branch":invalid})
                )
                .is_err()
            );
        }
        let base = if strategy == "Squash" {
            Some("topic")
        } else {
            None
        };
        let created = request(
            &mut client,
            json!({"type":"CreateWorktreeSession","workspace_id":1,"base_branch":base}),
        )?;
        let id = created["session"]["session_id"].as_str().ok_or("no chat")?;
        let before = request(&mut client, list.clone())?;
        assert_eq!(before["worktrees"][0]["session_id"], id);
        assert!(before["worktrees"][0]["turn_id"].is_null());
        let worker = thread::spawn(move || {
            respond(
                &listener,
                &calls(&[(
                    "create_file",
                    json!({"path":"新增.txt","text":"隔离变更\n"}),
                )]),
            );
            respond(&listener, &full_body());
        });
        client.command(&send(id, "first", "新增文件"))?;
        let mut cursor = SessionCursor {
            session_id: id.to_owned(),
            after: None,
        };
        workflow(&mut client, &mut cursor, completed)?;
        worker.join().expect("provider");
        let after = request(&mut client, list)?;
        assert_eq!(
            after["worktrees"]
                .as_array()
                .ok_or("missing checkout")?
                .len(),
            1
        );
        let task = &after["worktrees"][0];
        assert_eq!(before["worktrees"][0]["branch"], task["branch"]);
        assert_eq!(task["turn_id"], "first");
        assert!(!repo.join("新增.txt").exists());
        let prompt = request(
            &mut client,
            json!({"type":"WorktreeCommit","session_id":id,"turn_id":"first","message":"增加文件"}),
        )?;
        let head = decide(&mut client, &prompt, true)?["head"].clone();
        fs::write(repo.join("src.txt"), "diverged\n")?;
        git(&repo, &["commit", "-a", "--no-gpg-sign", "-qm", "diverge"])?;
        let target = git(&repo, &["rev-parse", "HEAD"])?;
        let merge = json!({"type":"MergeWorktreeBack","workspace_id":1,"session_id":id,"turn_id":"first",
            "target_branch":"main","target_head":target,"source_head":head,"strategy":strategy});
        let prompt = request(&mut client, merge.clone())?;
        assert_eq!(prompt["operation"], "git_merge");
        assert_eq!(prompt["arguments"][2], task["branch"]);
        assert_eq!(prompt["arguments"][6], strategy);
        assert_eq!(prompt["arguments"][7], "1");
        assert_eq!(prompt["arguments"][8], "1");
        assert_eq!(prompt["arguments"][11], "新增.txt");
        decide(&mut client, &prompt, false)?;
        assert!(decide(&mut client, &prompt, true).is_err());
        assert!(!repo.join("新增.txt").exists());
        let prompt = request(&mut client, merge.clone())?;
        fs::write(repo.join("新增.txt"), "external")?;
        assert!(decide(&mut client, &prompt, true).is_err());
        assert_eq!(fs::read_to_string(repo.join("新增.txt"))?, "external");
        fs::remove_file(repo.join("新增.txt"))?;
        let prompt = request(&mut client, merge.clone())?;
        let lock = repo.join(".git/refs/heads/main.lock");
        fs::write(&lock, "locked")?;
        let index = fs::read(repo.join(".git/index"))?;
        assert!(decide(&mut client, &prompt, true).is_err());
        assert_eq!(index, fs::read(repo.join(".git/index"))?);
        assert!(!repo.join("新增.txt").exists());
        assert_eq!(fs::read_to_string(&lock)?, "locked");
        fs::remove_file(lock)?;
        assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, target);
        assert!(git(&repo, &["status", "--porcelain"])?.is_empty());
        let prompt = request(&mut client, merge.clone())?;
        let result = decide(&mut client, &prompt, true)?;
        assert!(decide(&mut client, &prompt, true).is_err());
        assert!(request(&mut client, merge).is_err());
        assert_eq!(git(&repo, &["rev-parse", "HEAD"])?, result["head"]);
        assert_eq!(git(&repo, &["rev-parse", "HEAD^"])?, target);
        let parents = git(&repo, &["show", "-s", "--format=%P", "HEAD"])?;
        assert_eq!(
            parents.split_whitespace().count(),
            if strategy == "Merge" { 2 } else { 1 }
        );
        assert_eq!(fs::read_to_string(repo.join("新增.txt"))?, "隔离变更\n");
        assert!(git(&repo, &["status", "--porcelain"])?.is_empty());
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}
