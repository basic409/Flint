use flint_core::{
    NativeToolCancellationToken, NativeToolContext, NativeToolError, NativeToolResult, NativeTools,
    PermissionReason, WorkspaceCommand,
};
use flint_protocol::{AgentMode, Confidence, ModelRole, Usage};
use flint_storage::{AskOutcome, History, StoredText};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    tools: NativeTools,
    history: History,
    work: PathBuf,
    _temp: tempfile::TempDir,
}

fn fixture() -> Test<Fixture> {
    let temp = tempfile::tempdir()?;
    let work = temp.path().join("work");
    fs::create_dir(&work)?;
    let store = temp.path().join("store");
    let history = History::open(&store)?;
    history.init_desktop()?;
    let tools = NativeTools::open(&work, History::open(&store)?)?;
    Ok(Fixture {
        tools,
        history,
        work,
        _temp: temp,
    })
}

fn context(mode: AgentMode) -> NativeToolContext<'static> {
    NativeToolContext {
        session_id: "session",
        task_id: "task",
        turn_id: "turn",
        call_id: "edit",
        mode,
        plan_approved: false,
        approved_plan_scope: &[],
        can_intercept_effects: true,
        approval_request_id: None,
        now_ms: 100,
        deadline: Instant::now() + Duration::from_secs(10),
        cancellation: NativeToolCancellationToken::default(),
    }
}

fn usage() -> Usage {
    Usage {
        request_id: "fixture".into(),
        provider: "fixture".into(),
        model: "fixture".into(),
        role: ModelRole::Executor,
        confidence: Confidence::Unknown,
        input_tokens: None,
        output_tokens: None,
        reasoning_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        uncached_tokens: None,
        context_used: None,
        context_limit: None,
        cost: None,
    }
}

fn completed(result: NativeToolResult) -> Test<(String, String)> {
    let NativeToolResult::Completed {
        output,
        snapshot_id: Some(id),
    } = result
    else {
        return Err("expected a completed journaled edit".into());
    };
    Ok((output, id))
}

fn blocked(result: Result<NativeToolResult, NativeToolError>) -> bool {
    matches!(result, Err(_) | Ok(NativeToolResult::Denied { .. }))
}

#[test]
fn cancelling_after_the_safety_copy_keeps_disk_and_backup_intact() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::SandboxAuto);
    let path = Path::new("cancel.txt");
    fs::write(f.work.join(path), b"original")?;
    let (_, id) = completed(f.tools.write_file(&ctx, path, b"current")?)?;
    let result = f.tools.restore_snapshot("session", "turn", &id, 101, || {
        f.history
            .session_snapshots("session")
            .is_ok_and(|(rows, _)| rows.len() == 2)
    });
    assert!(matches!(result, Err(NativeToolError::Cancelled)));
    assert_eq!(fs::read(f.work.join(path))?, b"current");
    let (rows, _) = f.history.session_snapshots("session")?;
    assert_eq!(rows.len(), 2);
    let backup = f
        .history
        .before_image("session", "turn", &rows[0].snapshot_id)?;
    assert_eq!(backup.content.as_deref(), Some(b"current".as_slice()));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_moved_parent_aborts_publication_after_the_safety_copy() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::SandboxAuto);
    let path = Path::new("nested/file");
    let dir = f.work.join("nested");
    let moved = f.work.join("moved");
    fs::create_dir(&dir)?;
    fs::write(f.work.join(path), b"original")?;
    let (_, id) = completed(f.tools.write_file(&ctx, path, b"current")?)?;
    let result = f.tools.restore_snapshot("session", "turn", &id, 101, || {
        if !moved.exists()
            && f.history
                .session_snapshots("session")
                .is_ok_and(|(rows, _)| rows.len() == 2)
        {
            fs::rename(&dir, &moved).expect("move directory");
            fs::create_dir(&dir).expect("recreate directory");
        }
        false
    });
    assert!(result.is_err());
    assert_eq!(fs::read(moved.join("file"))?, b"current");
    assert_eq!(fs::read_dir(dir)?.count(), 0);
    Ok(())
}

#[test]
fn edit_and_shell_replace_snapshot_diff_and_undo() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::SandboxAuto);
    let path = Path::new("文件.txt");
    let original = "first\r\n原文\r\nend";
    fs::write(f.work.join(path), original)?;
    let initial = usage();
    let writer = f
        .history
        .start_streamed_ask("session", "task", "turn", "edit", &initial, 1)?;
    let (summary, id) =
        completed(
            f.tools
                .replace_in_file(&ctx, path, "原文", "new\r\nline", None)?,
        )?;
    assert_eq!(summary, "Replaced 1 occurrence(s) in 文件.txt (+2 -1)");
    assert_eq!(
        fs::read(f.work.join(path))?,
        "first\r\nnew\r\nline\r\nend".as_bytes()
    );
    writer.finish(AskOutcome::Answered("done"), 200)?;
    let before = f.history.before_image("session", "turn", &id)?;
    assert_eq!(before.content.as_deref(), Some(original.as_bytes()));
    let diffs = f.history.turn_diffs("session", 1)?;
    let [(_, StoredText::Inline(diff))] = diffs.as_slice() else {
        return Err("missing diff".into());
    };
    assert!(
        diff.as_str().contains("-原文")
            && diff.as_str().contains("+new")
            && diff.as_str().contains("+line")
    );
    f.tools.undo_turn("session", "turn")?;
    assert_eq!(fs::read(f.work.join(path))?, original.as_bytes());
    Ok(())
}

#[test]
fn edit_and_shell_replacement_diagnostics_are_exact_and_private() -> Test {
    let mut f = fixture()?;
    let path = Path::new("sample");
    let original = "aa aa\r\nmiddle\r\naa";
    fs::write(f.work.join(path), original)?;
    let ctx = context(AgentMode::FullAuto);
    for (needle, details) in [
        ("aa", &["found 3", "lines 1, 1, 3"][..]),
        ("aa\nmiddle", &["0 matches", "3 lines", "CRLF/LF"]),
        ("missing", &["0 matches", "3 lines"]),
    ] {
        let Err(NativeToolError::PatchMismatch(message)) =
            f.tools.replace_in_file(&ctx, path, needle, "bb", None)
        else {
            return Err("expected mismatch".into());
        };
        assert!(details.iter().all(|s| message.contains(s)));
        assert!(!message.contains("middle"));
        if needle == "missing" {
            assert!(!message.contains("CRLF"));
        }
    }
    for (old, n) in [("", 1), ("aa", 0), ("aa", usize::MAX)] {
        assert!(matches!(
            f.tools.replace_in_file(&ctx, path, old, "bb", Some(n)),
            Err(NativeToolError::InvalidInput(_))
        ));
    }
    assert!(
        f.tools
            .replace_in_file(&ctx, path, "aa", &"b".repeat(6 * 1024 * 1024), Some(3))
            .is_err()
    );
    assert_eq!(fs::read(f.work.join(path))?, original.as_bytes());
    let (summary, _) = completed(f.tools.replace_in_file(&ctx, path, "aa", "bb", Some(3))?)?;
    assert!(summary.contains("3 occurrence(s)") && summary.ends_with("(+3 -3)"));
    assert_eq!(fs::read(f.work.join(path))?, b"bb bb\r\nmiddle\r\nbb");
    fs::write(f.work.join(path), format!("aaaa\n{}", "a\n".repeat(5000)))?;
    let Err(NativeToolError::PatchMismatch(positions)) =
        f.tools.replace_in_file(&ctx, path, "a", "b", None)
    else {
        return Err("expected dense mismatch".into());
    };
    assert!(positions.contains("5004 matches") && positions.ends_with("1 (x4), 2-5001"));
    Ok(())
}

#[test]
fn replacement_positions_are_bounded_even_without_compressible_runs() -> Test {
    let mut f = fixture()?;
    let path = Path::new("positions.txt");
    let ctx = context(AgentMode::FullAuto);
    for count in [4096, 50_000] {
        let original = "🙂中\nother\n".repeat(count);
        fs::write(f.work.join(path), &original)?;
        let Err(NativeToolError::PatchMismatch(message)) =
            f.tools.replace_in_file(&ctx, path, "🙂中", "unused", None)
        else {
            return Err("expected position mismatch".into());
        };
        assert!(message.contains(&format!("found {count} matches on lines 1, 3, 5, ")));
        assert!(message.len() <= 360);
        assert!(message.ends_with('…'));
        assert_eq!(fs::read_to_string(f.work.join(path))?, original);
    }
    let original = "🙂".repeat(65_536);
    fs::write(f.work.join(path), &original)?;
    let Err(NativeToolError::PatchMismatch(message)) =
        f.tools.replace_in_file(&ctx, path, "🙂", "unused", None)
    else {
        return Err("expected single-line mismatch".into());
    };
    assert!(message.ends_with("found 65536 matches on lines 1 (x65536)"));
    assert_eq!(fs::read_to_string(f.work.join(path))?, original);
    Ok(())
}

#[test]
fn replacement_never_counts_normalized_or_indented_neighbors_as_exact() -> Test {
    let mut f = fixture()?;
    let path = Path::new("mixed.txt");
    let original = "call()\r\n  done()\r\ncall()\n\tdone()\ncall()\n  done()\n";
    fs::write(f.work.join(path), original)?;
    let ctx = context(AgentMode::FullAuto);
    let old = "call()\n  done()";
    let Err(NativeToolError::PatchMismatch(message)) =
        f.tools.replace_in_file(&ctx, path, old, "new()", Some(2))
    else {
        return Err("expected exactly one match".into());
    };
    assert!(message.ends_with("found 1 matches on lines 5"));
    assert_eq!(fs::read_to_string(f.work.join(path))?, original);
    completed(f.tools.replace_in_file(&ctx, path, old, "new()", Some(1))?)?;
    assert_eq!(
        fs::read_to_string(f.work.join(path))?,
        "call()\r\n  done()\r\ncall()\n\tdone()\nnew()\n"
    );
    Ok(())
}

#[test]
fn replacement_at_file_limit_keeps_long_multibyte_hints_diagnostic_only() -> Test {
    let mut f = fixture()?;
    let path = Path::new("long.txt");
    let mut ctx = context(AgentMode::FullAuto);
    ctx.deadline = Instant::now() + Duration::from_secs(30);
    let mut original = " ".to_owned();
    let limit = 16 * 1024 * 1024;
    original.push_str(&"中文🙂".repeat(limit / "中文🙂".len()));
    original.push_str("end\r\n");
    assert_eq!(original.len(), limit);
    fs::write(f.work.join(path), &original)?;
    let old = original.replacen(' ', "\t", 1);
    let Err(NativeToolError::PatchMismatch(message)) =
        f.tools.replace_in_file(&ctx, path, &old, "unused", None)
    else {
        return Err("expected whitespace mismatch".into());
    };
    assert!(message.contains("indentation/whitespace starting at line 1"));
    assert!(message.ends_with("1: [oversized line omitted]"));
    assert!(message.len() <= 360);
    assert_eq!(fs::read_to_string(f.work.join(path))?, original);
    Ok(())
}

#[test]
fn replacement_hints_locate_trimmed_blocks_and_changed_anchors_without_writing() -> Test {
    let mut f = fixture()?;
    let path = Path::new("source.txt");
    let ctx = context(AgentMode::FullAuto);
    for (original, old, expected, preview) in [
        (
            "header\r\n  call()\r\n  call()\r\n\tcall() \r\n  done()\r\nfooter",
            "call()\ncall()\ndone()",
            "indentation/whitespace starting at line 3",
            "\n2:   call()\n3:   call()\n4: \tcall() ",
        ),
        (
            "skip\nother()\n  process_items(batch)\nend()\nbegin()\n  process_items(batch)\n  changed()\nfooter",
            "begin()\nprocess_items(batch)\nold()",
            "anchor suggests a match starting at line 5",
            "\n5: begin()\n6:   process_items(batch)\n7:   changed()",
        ),
        (
            "header\nfirst\nsecond\nthird\n    fourth\nfifth\nfooter",
            "first\nsecond\nthird\n\tfourth\nfifth",
            "indentation/whitespace starting at line 2",
            "\n4: third\n5:     fourth\n6: fifth",
        ),
        (
            "top\n    let total = count + 2;\nbottom\nfooter",
            "let total = count + 1;",
            "anchor suggests a match starting at line 2",
            "\n1: top\n2:     let total = count + 2;\n3: bottom",
        ),
    ] {
        fs::write(f.work.join(path), original)?;
        let Err(NativeToolError::PatchMismatch(message)) =
            f.tools
                .replace_in_file(&ctx, path, old, "never written", None)
        else {
            return Err("expected exact-match failure".into());
        };
        assert!(message.contains(expected), "{message}");
        assert!(message.ends_with(preview), "{message}");
        assert_eq!(message.lines().count(), 4);
        assert_eq!(fs::read_to_string(f.work.join(path))?, original);
    }
    Ok(())
}

#[test]
fn replacement_hints_handle_dense_overlapping_blocks_and_oversized_neighbors() -> Test {
    let mut f = fixture()?;
    let path = Path::new("dense.txt");
    let ctx = context(AgentMode::FullAuto);
    let original = format!(
        "{}  final()\n{}",
        "  repeat()\n".repeat(12000),
        "x".repeat(64 * 1024)
    );
    fs::write(f.work.join(path), &original)?;
    let old = format!("{}final()", "  repeat()\n".repeat(4000));
    let Err(NativeToolError::PatchMismatch(message)) =
        f.tools
            .replace_in_file(&ctx, path, &old, "never written", None)
    else {
        return Err("expected exact-match failure".into());
    };
    assert!(message.contains("indentation/whitespace starting at line 8001"));
    assert!(
        message.ends_with("\n12000:   repeat()\n12001:   final()\n12002: [oversized line omitted]")
    );
    assert!(message.len() <= 360);
    assert_eq!(fs::read_to_string(f.work.join(path))?, original);
    Ok(())
}

#[test]
fn replacement_preview_redacts_before_utf8_truncation_and_limits_the_whole_message() -> Test {
    let mut f = fixture()?;
    let path = Path::new("sample");
    let ctx = context(AgentMode::FullAuto);
    let original = format!(
        "unrelated\nprivate-value {}{}=fixture\n  print({})\n{}=fixture\nunrelated",
        " ".repeat(500),
        concat!("api_", "key"),
        "文🙂".repeat(2000),
        concat!("access_", "token"),
    );
    fs::write(f.work.join(path), &original)?;
    let old = format!("\tprint({})", "文🙂".repeat(2000));
    let Err(NativeToolError::PatchMismatch(message)) =
        f.tools
            .replace_in_file(&ctx, path, &old, "never written", None)
    else {
        return Err("expected exact-match failure".into());
    };
    assert!(message.len() <= 360);
    assert_eq!(message.lines().count(), 4);
    assert_eq!(message.matches("[redacted sensitive output]").count(), 2);
    assert!(message.contains("3:   print(文🙂") && message.contains('…'));
    for hidden in ["fixture", "unrelated", "private-value"] {
        assert!(!message.contains(hidden));
    }
    assert_eq!(fs::read_to_string(f.work.join(path))?, original);
    Ok(())
}

#[test]
fn edit_and_shell_nested_create_overwrite_diff_and_undo() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::SandboxAuto);
    let new = Path::new("src/深层/file.txt");
    let old = Path::new("old.txt");
    fs::write(f.work.join(old), b"old\r\n")?;
    let target = f.tools.resolve_edit_scope(new)?;
    assert_eq!(target, fs::canonicalize(&f.work)?.join(new));
    assert!(!f.work.join("src").exists());
    let initial = usage();
    let writer = f
        .history
        .start_streamed_ask("session", "task", "turn", "write", &initial, 1)?;
    let (_, created) = completed(
        f.tools
            .write_file_with_overwrite(&ctx, new, "new\n", false)?,
    )?;
    assert!(
        f.tools
            .write_file_with_overwrite(&ctx, new, "bad", false)
            .is_err()
    );
    assert_eq!(fs::read(&target)?, b"new\n");
    let overwrite = NativeToolContext {
        call_id: "overwrite",
        ..ctx
    };
    let (_, replaced) = completed(
        f.tools
            .write_file_with_overwrite(&overwrite, old, "after\n", true)?,
    )?;
    assert_eq!(fs::read(f.work.join(old))?, b"after\n");
    writer.finish(AskOutcome::Answered("done"), 200)?;
    assert!(
        f.history
            .before_image("session", "turn", &created)?
            .content
            .is_none()
    );
    assert_eq!(
        f.history
            .before_image("session", "turn", &replaced)?
            .content
            .as_deref(),
        Some(b"old\r\n".as_slice())
    );
    let diffs = f.history.turn_diffs("session", 1)?;
    assert_eq!(diffs.len(), 2);
    for (path, body) in diffs {
        let StoredText::Inline(diff) = body else {
            return Err("missing inline diff".into());
        };
        if Path::new(&path) == old {
            assert!(diff.as_str().contains("-old") && diff.as_str().contains("+after"));
        } else {
            assert_eq!(Path::new(&path), new);
            assert!(diff.as_str().contains("--- /dev/null") && diff.as_str().contains("+new"));
        }
    }
    f.tools.undo_turn("session", "turn")?;
    assert!(!target.exists());
    assert_eq!(fs::read(f.work.join(old))?, b"old\r\n");
    Ok(())
}

#[test]
fn edit_and_shell_permissions_precede_directory_creation_and_bind_exact_targets() -> Test {
    let mut f = fixture()?;
    let target = Path::new("nested/path/a");
    let other = Path::new("nested/path/b");
    let scope = [f.tools.resolve_edit_scope(target)?];
    let ctx = NativeToolContext {
        plan_approved: true,
        approved_plan_scope: &scope,
        ..context(AgentMode::Plan)
    };
    let NativeToolResult::AwaitingApproval { request, reason } = f
        .tools
        .write_file_with_overwrite(&ctx, other, "new", false)?
    else {
        return Err("scope expanded".into());
    };
    assert_eq!(reason, PermissionReason::OutsideApprovedPlan);
    assert_eq!(
        Path::new(&request.target),
        f.tools.resolve_edit_scope(other)?
    );
    for denied in [
        context(AgentMode::Ask),
        NativeToolContext {
            can_intercept_effects: false,
            ..context(AgentMode::FullAuto)
        },
    ] {
        assert!(matches!(
            f.tools.create_file(&denied, target, b"bad")?,
            NativeToolResult::Denied { .. }
        ));
    }
    assert!(matches!(
        f.tools
            .create_file(&context(AgentMode::Plan), target, b"x")?,
        NativeToolResult::AwaitingApproval {
            reason: PermissionReason::PlanApprovalRequired,
            ..
        }
    ));
    assert!(!f.work.join("nested").exists());
    assert!(f.history.reply_permission_request(
        &request.request_id,
        "session",
        "task",
        true,
        110
    )?);
    let approved = NativeToolContext {
        approval_request_id: Some(&request.request_id),
        now_ms: 120,
        ..ctx
    };
    assert!(matches!(
        f.tools
            .write_file_with_overwrite(&approved, other, "new", true),
        Err(NativeToolError::ApprovalMismatch)
    ));
    fs::create_dir(f.work.join("nested"))?;
    assert!(matches!(
        f.tools.create_file(&approved, other, b"new"),
        Err(NativeToolError::ApprovalMismatch)
    ));
    assert!(!f.work.join("nested/path").exists());
    let scoped = NativeToolContext {
        approval_request_id: None,
        ..approved
    };
    completed(f.tools.create_file(&scoped, target, b"ok")?)?;
    assert_eq!(fs::read(f.work.join(target))?, b"ok");
    Ok(())
}

#[test]
fn edit_and_shell_paths_links_and_reserved_names_are_blocked() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::FullAuto);
    let outside = f.work.with_file_name("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("file"), "before")?;
    #[cfg(windows)]
    {
        let image = fs::canonicalize(r"\\?\GLOBALROOT\SystemRoot\System32\cmd.exe")?;
        let status = std::process::Command::new(image)
            .current_dir(&f.work)
            .env_clear()
            .args(["/D", "/C", "mklink", "/J", "link", r"..\outside"])
            .output()?;
        assert!(status.status.success(), "junction creation failed");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, f.work.join("link"))?;
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(outside.join("file"), f.work.join("symlink"))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("file"), f.work.join("symlink"))?;
    #[cfg(windows)]
    assert!(blocked(query(&mut f.tools, &ctx, "link", "/?", None)));
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_file(outside.join("file"), f.work.join("Cargo.toml"))?;
        assert!(blocked(query(
            &mut f.tools,
            &ctx,
            ".",
            ".:Cargo.toml",
            None
        )));
    }
    fs::hard_link(outside.join("file"), f.work.join("alias"))?;
    for name in ["link/file", "link/missing", "symlink", "alias"] {
        assert!(blocked(f.tools.run_workspace_command(
            &ctx,
            "git",
            vec!["status".into(), "--".into(), name.into()],
            None,
            None,
            None,
        )));
    }
    for name in [
        "link/file",
        "link/missing/file",
        "../outside/file",
        "dir/../../outside/file",
        "alias",
        "symlink",
        ".Git/config",
        "new/.git/config",
        "other:stream",
        "new./x",
        "COM1.txt",
        "bad\0path",
        "new/../file",
    ] {
        let path = Path::new(name);
        assert!(f.tools.resolve_edit_scope(path).is_err());
        assert!(blocked(
            f.tools.write_file_with_overwrite(&ctx, path, "after", true)
        ));
        assert!(blocked(
            f.tools.replace_in_file(&ctx, path, "before", "after", None)
        ));
    }
    assert!(blocked(f.tools.replace_in_file(
        &ctx,
        &outside.join("file"),
        "before",
        "after",
        None
    )));
    assert!(blocked(f.tools.write_file(
        &ctx,
        &outside.join("file"),
        b"bad"
    )));
    assert_eq!(fs::read(outside.join("file"))?, b"before");
    assert!(!outside.join("missing").exists());
    Ok(())
}

#[test]
fn edit_and_shell_replacement_grant_rechecks_identity_and_consumes_once() -> Test {
    let mut f = fixture()?;
    let path = Path::new("source");
    fs::write(f.work.join(path), "one")?;
    let ask = context(AgentMode::Ask);
    assert!(matches!(
        f.tools.replace_in_file(&ask, path, "one", "two", None)?,
        NativeToolResult::Denied {
            reason: PermissionReason::WriteDeniedInAsk
        }
    ));
    let ctx = NativeToolContext {
        plan_approved: true,
        ..context(AgentMode::Plan)
    };
    let NativeToolResult::AwaitingApproval { request, reason } =
        f.tools.replace_in_file(&ctx, path, "one", "two", None)?
    else {
        return Err("missing patch approval".into());
    };
    assert_eq!(reason, PermissionReason::OutsideApprovedPlan);
    assert!(request.arguments[0].contains("replace_in_file"));
    assert!(f.history.reply_permission_request(
        &request.request_id,
        "session",
        "task",
        true,
        110
    )?);
    let grant = NativeToolContext {
        approval_request_id: Some(&request.request_id),
        now_ms: 120,
        ..ctx
    };
    assert!(matches!(
        f.tools.replace_in_file(&grant, path, "one", "three", None),
        Err(NativeToolError::ApprovalMismatch)
    ));
    assert!(matches!(
        f.tools.apply_patch(&grant, path, "@@ -1 +1 @@\n-one\n+two"),
        Err(NativeToolError::ApprovalMismatch)
    ));
    assert_eq!(fs::read(f.work.join(path))?, b"one");
    #[cfg(windows)]
    {
        // An open reader must prevent publication before the one-shot grant
        // is spent. Closing it should allow the exact same request to finish.
        let reader = fs::File::open(f.work.join(path))?;
        assert!(
            matches!(f.tools.replace_in_file(&grant, path, "one", "two", None),
            Err(NativeToolError::Io(e)) if e.raw_os_error() == Some(32))
        );
        assert!(matches!(
            f.history
                .permission_request(&request.request_id)?
                .map(|p| p.state),
            Some(flint_storage::PermissionRequestState::Approved)
        ));
        assert!(
            f.history
                .unconfirmed_native_snapshot("session", "task")?
                .is_none()
        );
        assert_eq!(fs::read(f.work.join(path))?, b"one");
        drop(reader);
    }
    completed(f.tools.replace_in_file(&grant, path, "one", "two", None)?)?;
    assert_eq!(fs::read(f.work.join(path))?, b"two");
    assert!(matches!(
        f.history
            .permission_request(&request.request_id)?
            .map(|p| p.state),
        Some(flint_storage::PermissionRequestState::Consumed)
    ));
    Ok(())
}

#[test]
fn edit_and_shell_nested_plan_grant_revisions_and_undo_conflict() -> Test {
    let mut f = fixture()?;
    let path = Path::new("new/目录/deep/file.txt");
    let exact = [f.tools.resolve_edit_scope(path)?];
    let initial = usage();
    let mut owner = History::open(&f.work.with_file_name("store"))?;
    let writer = owner.start_streamed_ask("session", "task", "turn", "new", &initial, 1)?;
    let ctx = NativeToolContext {
        plan_approved: true,
        ..context(AgentMode::Plan)
    };
    let NativeToolResult::AwaitingApproval { request, reason } = f
        .tools
        .write_file_with_overwrite(&ctx, path, "alpha", false)?
    else {
        return Err("expected exact file approval".into());
    };
    assert_eq!(reason, PermissionReason::OutsideApprovedPlan);
    assert_eq!(Path::new(&request.target), exact[0]);
    assert!(!f.work.join("new").exists());
    assert!(f.history.reply_permission_request(
        &request.request_id,
        "session",
        "task",
        true,
        110
    )?);
    let approved = NativeToolContext {
        approval_request_id: Some(&request.request_id),
        now_ms: 120,
        ..ctx
    };
    assert!(matches!(
        f.tools.create_file(&approved, path, b"beta"),
        Err(NativeToolError::ApprovalMismatch)
    ));
    assert!(!f.work.join("new").exists());
    let (_, original) = completed(f.tools.create_file(&approved, path, b"alpha")?)?;
    assert!(
        f.history
            .before_image("session", "turn", &original)?
            .content
            .is_none()
    );
    assert_eq!(f.tools.resolve_edit_scope(path)?, exact[0]);
    let scoped = NativeToolContext {
        call_id: "revision",
        approved_plan_scope: &exact,
        plan_approved: true,
        ..context(AgentMode::Plan)
    };
    completed(f.tools.replace_in_file(&scoped, path, "alpha", "β", None)?)?;
    writer.finish(AskOutcome::Answered("done"), 200)?;
    let diffs = f.history.turn_diffs("session", 1)?;
    let [(_, StoredText::Inline(diff))] = diffs.as_slice() else {
        return Err("expected one cumulative diff".into());
    };
    assert!(diff.as_str().contains("--- /dev/null") && diff.as_str().contains("+β"));
    fs::write(&exact[0], "concurrent")?;
    assert!(matches!(
        f.tools.undo_turn("session", "turn"),
        Err(NativeToolError::TargetChanged)
    ));
    assert_eq!(fs::read(&exact[0])?, b"concurrent");
    fs::write(&exact[0], "β")?;
    f.tools.undo_turn("session", "turn")?;
    assert!(!exact[0].exists());
    Ok(())
}

#[cfg(windows)]
#[test]
fn edit_and_shell_plan_cannot_follow_a_redirected_scope() -> Test {
    let mut f = fixture()?;
    let scope = [f.tools.resolve_edit_scope(Path::new("planned"))?];
    let other = f.work.join("other");
    fs::write(&other, "original")?;
    std::os::windows::fs::symlink_file(&other, &scope[0])?;
    let ctx = NativeToolContext {
        plan_approved: true,
        approved_plan_scope: &scope,
        ..context(AgentMode::Plan)
    };
    assert!(blocked(f.tools.replace_in_file(
        &ctx,
        Path::new("other"),
        "original",
        "changed",
        None
    )));
    assert_eq!(fs::read(other)?, b"original");
    Ok(())
}

#[test]
fn edit_and_shell_no_new_parents_on_size_or_audit_failure() -> Test {
    let mut f = fixture()?;
    let path = Path::new("missing/parent/file");
    let ctx = context(AgentMode::SandboxAuto);
    assert!(matches!(
        f.tools
            .write_file_with_overwrite(&ctx, path, vec![0; 16 * 1024 * 1024 + 1], true),
        Err(NativeToolError::InvalidInput(_))
    ));
    let db = rusqlite::Connection::open(f.work.with_file_name("store").join("history.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_intent BEFORE INSERT ON native_effects
        BEGIN SELECT RAISE(ABORT,'intent unavailable'); END;",
    )?;
    let result = f
        .tools
        .write_file_with_overwrite(&ctx, path, "after", false);
    assert!(result.is_err_and(|e| e.to_string().contains("intent unavailable")));
    assert!(!f.work.join("missing").exists());
    Ok(())
}

#[cfg(windows)]
fn query(
    tools: &mut NativeTools,
    ctx: &NativeToolContext<'_>,
    cwd: &str,
    arg: &str,
    limit: Option<usize>,
) -> Result<NativeToolResult, NativeToolError> {
    tools.run_workspace_command(
        ctx,
        "where",
        vec![arg.into()],
        Some(cwd.into()),
        None,
        limit,
    )
}

fn command_output(result: NativeToolResult) -> Test<String> {
    let NativeToolResult::Completed {
        output,
        snapshot_id: None,
    } = result
    else {
        return Err("expected completed workspace query".into());
    };
    Ok(output)
}

fn invoke(
    tools: &mut NativeTools,
    ctx: &NativeToolContext<'_>,
    program: &str,
    args: &[&str],
) -> Result<NativeToolResult, NativeToolError> {
    tools.run_workspace_command(
        ctx,
        program,
        args.iter().map(|s| (*s).to_owned()).collect(),
        None,
        Some(5_000),
        Some(4096),
    )
}

#[test]
fn workspace_tools_require_exact_approval_and_allow_full_auto() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::SandboxAuto);
    for (tool, arg) in [("cargo", "test"), ("git", "status")] {
        assert!(matches!(
            invoke(&mut f.tools, &ctx, tool, &[arg])?,
            NativeToolResult::AwaitingApproval {
                reason: PermissionReason::HighRiskOperation,
                ..
            }
        ));
    }
    let NativeToolResult::AwaitingApproval { request, reason } =
        invoke(&mut f.tools, &ctx, "git", &["--version"])?
    else {
        return Err("expected approval for installed development tool".into());
    };
    assert_eq!(reason, PermissionReason::HighRiskOperation);
    assert_eq!(Path::new(&request.target), fs::canonicalize(&f.work)?);
    let image = Path::new(&request.arguments[0]);
    assert!(image.is_absolute() && image.is_file());
    assert_eq!(fs::canonicalize(image)?, image);
    assert_eq!(
        &request.arguments[1..],
        [
            "--version",
            "timeout_ms=5000",
            "max_output_bytes=4096",
            "program=git"
        ]
    );
    assert!(f.history.reply_permission_request(
        &request.request_id,
        "session",
        "task",
        true,
        110
    )?);
    let approved = NativeToolContext {
        approval_request_id: Some(&request.request_id),
        now_ms: 120,
        ..ctx
    };
    assert!(matches!(
        invoke(&mut f.tools, &approved, "git", &["status"]),
        Err(NativeToolError::ApprovalMismatch)
    ));
    assert!(matches!(
        f.tools.run_workspace_command(
            &approved,
            "git",
            vec!["--version".into()],
            None,
            Some(2000),
            Some(4096)
        ),
        Err(NativeToolError::ApprovalMismatch)
    ));
    let output = command_output(invoke(&mut f.tools, &approved, "git", &["--version"])?)?;
    assert!(output.starts_with("exit_code=0 ") && output.contains("git version"));
    assert!(matches!(
        invoke(&mut f.tools, &approved, "git", &["--version"])?,
        NativeToolResult::Denied {
            reason: PermissionReason::ApprovalRejected
        }
    ));
    let auto = context(AgentMode::FullAuto);
    let output = command_output(invoke(&mut f.tools, &auto, "cargo", &["--version"])?)?;
    assert!(output.starts_with("exit_code=0 ") && output.contains("cargo "));
    for ctx in [
        context(AgentMode::Ask),
        NativeToolContext {
            can_intercept_effects: false,
            ..auto
        },
    ] {
        assert!(matches!(
            invoke(&mut f.tools, &ctx, "git", &["status"])?,
            NativeToolResult::Denied { .. }
        ));
    }
    Ok(())
}

#[test]
fn model_approval_is_bound_to_the_invocation_and_consumed_once() -> Test {
    let mut f = fixture()?;
    fs::create_dir(f.work.join("nested"))?;
    let ctx = context(AgentMode::Ask);
    let command = || WorkspaceCommand {
        program: "cargo".into(),
        args: vec!["--version".into()],
        cwd: Some("nested".into()),
        timeout_ms: Some(5000),
        max_output_bytes: Some(4096),
    };
    let NativeToolResult::AwaitingApproval { request, .. } =
        f.tools.run_model_command(&ctx, command(), false)?
    else {
        return Err("missing model approval".into());
    };
    assert_eq!(
        Path::new(&request.target),
        fs::canonicalize(f.work.join("nested"))?
    );
    assert_eq!(
        &request.arguments[1..],
        [
            "--version",
            "timeout_ms=5000",
            "max_output_bytes=4096",
            "program=cargo"
        ]
    );
    assert!(f.history.reply_permission_request(
        &request.request_id,
        "session",
        "task",
        true,
        110
    )?);
    let approved = NativeToolContext {
        approval_request_id: Some(&request.request_id),
        now_ms: 120,
        ..ctx
    };
    for changed in [
        WorkspaceCommand {
            program: "rustc".into(),
            ..command()
        },
        WorkspaceCommand {
            args: vec!["version".into()],
            ..command()
        },
        WorkspaceCommand {
            cwd: None,
            ..command()
        },
        WorkspaceCommand {
            max_output_bytes: Some(512),
            ..command()
        },
    ] {
        assert!(matches!(
            f.tools.run_model_command(&approved, changed, false),
            Err(NativeToolError::ApprovalMismatch)
        ));
    }
    let different_call = NativeToolContext {
        call_id: "another-call",
        cancellation: approved.cancellation.clone(),
        ..approved
    };
    assert!(matches!(
        f.tools.run_model_command(&different_call, command(), false),
        Err(NativeToolError::ApprovalMismatch)
    ));
    let output = command_output(f.tools.run_model_command(&approved, command(), false)?)?;
    assert!(output.starts_with("exit_code=0 ") && output.contains("cargo "));
    assert!(matches!(
        f.tools.run_model_command(&approved, command(), false)?,
        NativeToolResult::Denied {
            reason: PermissionReason::ApprovalRejected
        }
    ));
    Ok(())
}

#[test]
fn both_command_entry_points_apply_the_same_argument_budget() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::FullAuto);
    for args in [
        vec!["x".to_owned(); WorkspaceCommand::MAX_ARGS + 1],
        vec!["x".repeat(32 * 1024 + 1)],
    ] {
        let command = WorkspaceCommand {
            program: "git".into(),
            args: args.clone(),
            cwd: None,
            timeout_ms: None,
            max_output_bytes: None,
        };
        for result in [
            f.tools.run_model_command(&ctx, command, false),
            f.tools
                .run_workspace_command(&ctx, "git", args, None, None, None),
        ] {
            assert!(matches!(
                result,
                Err(NativeToolError::InvalidInput(
                    "command arguments are too large"
                ))
            ));
        }
    }
    Ok(())
}

#[test]
fn command_denials_precede_approval_in_every_mode() -> Test {
    let mut f = fixture()?;
    for mode in [
        AgentMode::Ask,
        AgentMode::Plan,
        AgentMode::SandboxAuto,
        AgentMode::FullAuto,
    ] {
        let ctx = context(mode);
        for tool in [
            "sudo",
            "runas",
            "su",
            "format",
            "mkfs",
            "mkfs.ext4",
            "diskpart",
            "reg",
            "SHUTDOWN.EXE",
            "reboot",
            "cmd.exe",
            "powershell",
            "pwsh",
            "sh",
            "bash",
            "unknown",
            "../git",
            "./cargo",
            "git.exe.cmd",
            "/bin/sh",
            r"C:\git.exe",
        ] {
            assert!(matches!(
                invoke(&mut f.tools, &ctx, tool, &["--version"])?,
                NativeToolResult::Denied {
                    reason: PermissionReason::UnknownImpact
                }
            ));
        }
        for (tool, args) in [
            ("cmd", &["/c", "git status"][..]),
            ("sh", &["-c", "git status"]),
            ("python", &["-c", "print(1)"]),
            ("python3", &["-m", "subprocess"]),
            ("node", &["--eval", "1"]),
            ("git", &["-c", "alias.a=status", "a"]),
            ("git", &["status", "&&", "reboot"]),
            ("git", &["status", "../outside"]),
            ("cargo", &["test", "--manifest-path=../outside"]),
            ("rg", &["--pre=sh", "text"]),
            ("rg", &["text", "/etc"]),
            ("npm", &["exec", "cmd", "/c", "echo"]),
            ("cmake", &["-E", "env", "sh"]),
            ("make", &["--eval=target"]),
            ("cargo", &["run", "--", "sudo"]),
            ("git", &["status", r"C:\outside"]),
            ("git", &["status", "name\u{202e}text"]),
            ("where", &["*"]),
            ("which", &["bash"]),
        ] {
            assert!(
                matches!(
                    invoke(&mut f.tools, &ctx, tool, args)?,
                    NativeToolResult::Denied {
                        reason: PermissionReason::UnknownImpact
                    }
                ),
                "{tool}"
            );
        }
        for (tool, args) in [
            ("git", &["status", "bad\0value"][..]),
            ("git\0", &["status"]),
        ] {
            assert!(matches!(
                invoke(&mut f.tools, &ctx, tool, args),
                Err(NativeToolError::InvalidInput(
                    "invalid command or execution limits"
                ))
            ));
        }
        for cwd in [
            f.work.clone(),
            "../escape".into(),
            "absent".into(),
            ".git".into(),
        ] {
            assert!(blocked(f.tools.run_workspace_command(
                &ctx,
                "git",
                vec!["status".into()],
                Some(cwd),
                None,
                None
            )));
        }
    }
    Ok(())
}

#[cfg(windows)]
const PYTHON: &str = "python";
#[cfg(unix)]
const PYTHON: &str = "python3";

#[cfg(windows)]
#[test]
fn workspace_batch_shims_require_a_native_launcher() -> Test {
    const NAME: &str = "workspace_batch_shims_require_a_native_launcher";
    const CHILD: &str = "FLINT_BATCH_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("tool directory");
        fs::create_dir(&dir)?;
        for ext in ["cmd", "bat"] {
            fs::write(dir.join(format!("npm.{ext}")), "fixture")?;
        }
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", NAME])
            .env(CHILD, "1")
            .env("PATH", dir)
            .output()?;
        assert!(child.status.success());
        assert!(String::from_utf8(child.stdout)?.contains("1 passed"));
        return Ok(());
    }
    let mut f = fixture()?;
    let ctx = context(AgentMode::FullAuto);
    for tool in ["npm", "npm.cmd", "npm.bat"] {
        assert!(matches!(
            invoke(&mut f.tools, &ctx, tool, &["--version"])?,
            NativeToolResult::Denied {
                reason: PermissionReason::UnknownImpact
            }
        ));
        for arg in ["a&b", "a%X%", "a|b", "a!x!", "a b", "a^b", "(a)", "a\nb"] {
            assert!(matches!(
                invoke(&mut f.tools, &ctx, tool, &["run", arg])?,
                NativeToolResult::Denied {
                    reason: PermissionReason::UnknownImpact
                }
            ));
        }
    }
    Ok(())
}

#[test]
fn workspace_child_receives_only_safe_environment_and_redacts_both_streams() -> Test {
    // Set synthetic sentinels on a dedicated parent, never mutate the parallel
    // test runner's environment or print any host variable.
    const PRIVATE: &str = concat!("FLINT_TEST_API_", "KE", "Y");
    const MIXED: &str = concat!("Flint_To", "Ken_Fixture");
    const EXTRA: &str = "FLINT_TEST_UNLISTED";
    if std::env::var_os(EXTRA).is_none() {
        let result = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "workspace_child_receives_only_safe_environment_and_redacts_both_streams",
            ])
            .env(EXTRA, "fixture")
            .env(PRIVATE, "fixture")
            .env(MIXED, "fixture")
            .env("RUST_TEST_THREADS", "2")
            .output()?;
        assert!(result.status.success());
        assert!(String::from_utf8(result.stdout)?.contains("1 passed"));
        return Ok(());
    }
    let mut f = fixture()?;
    let dir = f.work.join("nested");
    fs::create_dir(&dir)?;
    fs::write(
        dir.join("probe.py"),
        format!(
            r#"import os, sys
assert os.environ.get('PATH')
assert os.environ.get('RUST_TEST_THREADS') == '2'
assert all(k not in os.environ for k in ({PRIVATE:?}, {MIXED:?}, {EXTRA:?}))
assert sys.argv[1:] == ['one argument', 'second']
print('safe output')
print('{PRIVATE}=hidden-stdout')
print('{MIXED}=hidden-stderr', file=sys.stderr)
"#
        ),
    )?;
    let output = command_output(f.tools.run_workspace_command(
        &context(AgentMode::FullAuto),
        PYTHON,
        vec!["probe.py".into(), "one argument".into(), "second".into()],
        Some("nested".into()),
        None,
        None,
    )?)?;
    assert!(output.starts_with("exit_code=0 ") && output.contains("safe output"));
    let (out, err) = output
        .split_once("\nstderr:\n")
        .ok_or("missing stream separator")?;
    assert_eq!(out.matches("[redacted sensitive output]").count(), 1);
    assert_eq!(err.matches("[redacted sensitive output]").count(), 1);
    assert!(!output.contains("hidden-"));
    Ok(())
}

#[test]
fn output_is_redacted_before_the_shared_utf8_budget_is_applied() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::FullAuto);
    let mut capture = |source: &str, limit| -> Test<String> {
        fs::write(f.work.join("sample.py"), source)?;
        command_output(f.tools.run_workspace_command(
            &ctx,
            PYTHON,
            vec!["sample.py".into()],
            None,
            None,
            Some(limit),
        )?)
    };
    let output = capture(
        "import sys\nsys.stdout.buffer.write('好'.encode())\nsys.stderr.buffer.write(b'abc')\n",
        5,
    )?;
    assert!(output.ends_with("\nstdout:\n好\nstderr:\nab\n[truncated]"));
    let line = format!("print('private-marker ' + '{}')", concat!("TEST_TO", "KEN"));
    let output = capture(&line, 7)?;
    assert!(output.ends_with("\nstdout:\n\nstderr:\n\n[truncated]"));
    let output = capture("print('ok')\nprint('x' * 10000)\n", 16)?;
    assert!(output.contains("ok") && output.ends_with("[truncated]"));
    assert!(!output.contains("xxx"));
    Ok(())
}

#[test]
fn command_timeout_and_cancellation_reap_a_surviving_descendant() -> Test {
    use std::{net::TcpListener, thread};
    for cancel in [false, true] {
        let mut f = fixture()?;
        fs::write(
            f.work.join("leader.py"),
            r#"import subprocess, sys, time
subprocess.Popen([sys.executable, "leaf.py"])
# Keep the leader alive until the descendant has completed startup. This keeps
# a slow Windows process launch from racing the command timeout.
deadline = time.monotonic() + 30
while time.monotonic() < deadline:
    try:
        with open("port") as ready:
            if ready.read().strip():
                break
    except FileNotFoundError:
        pass
    time.sleep(0.01)
"#,
        )?;
        // The leader exits after the descendant is ready. Ignoring TERM forces
        // escalation on Unix.
        // The bound port gives observable liveness independent of PID reuse.
        fs::write(
            f.work.join("leaf.py"),
            r#"import os, signal, socket, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
s = socket.socket()
s.bind(('127.0.0.1', 0))
s.listen()
with open("port.tmp", "w") as f:
    f.write(str(s.getsockname()[1]))
    f.flush()
    os.fsync(f.fileno())
os.replace("port.tmp", "port")
time.sleep(15)
"#,
        )?;
        let ctx = context(AgentMode::FullAuto);
        let token = ctx.cancellation.clone();
        let port = f.work.join("port");
        let watcher = thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(30);
            while Instant::now() < until {
                if let Some(number) = fs::read_to_string(&port)
                    .ok()
                    .and_then(|s| s.parse::<u16>().ok())
                {
                    if TcpListener::bind(("127.0.0.1", number)).is_ok() {
                        return None;
                    }
                    if cancel {
                        token.cancel();
                    }
                    return Some(number);
                }
                thread::sleep(Duration::from_millis(10));
            }
            None
        });
        let started = Instant::now();
        let result = f.tools.run_workspace_command(
            &ctx,
            PYTHON,
            vec!["leader.py".into()],
            None,
            Some(8_000),
            None,
        );
        let number = watcher
            .join()
            .map_err(|_| "observer failed")?
            .ok_or("missing live descendant")?;
        if cancel {
            assert!(matches!(result, Err(NativeToolError::Cancelled)));
        } else {
            assert!(matches!(result, Err(NativeToolError::TimedOut)));
        }
        assert!(started.elapsed() < Duration::from_secs(15));
        let release_deadline = Instant::now() + Duration::from_secs(5);
        let _released = loop {
            match TcpListener::bind(("127.0.0.1", number)) {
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
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn edit_and_shell_windows_cwd_ticket_binding_and_replay() -> Test {
    let mut f = fixture()?;
    let dir = f.work.join("nested");
    fs::create_dir(&dir)?;
    fs::write(dir.join("Cargo.toml"), b"fixture")?;
    // A project-local image must have no influence on executable resolution.
    fs::write(dir.join("where.exe"), b"invalid image")?;
    let ctx = context(AgentMode::SandboxAuto);
    let arg = ".:Cargo.toml";
    let NativeToolResult::AwaitingApproval { request, reason } =
        query(&mut f.tools, &ctx, "nested", arg, None)?
    else {
        return Err("missing command approval".into());
    };
    assert_eq!(reason, PermissionReason::HighRiskOperation);
    assert_eq!(request.operation, "run_workspace_command");
    assert_eq!(Path::new(&request.target), fs::canonicalize(&dir)?);
    assert!(request.arguments.iter().any(|s| s == arg));
    assert!(f.history.reply_permission_request(
        &request.request_id,
        "session",
        "task",
        true,
        110
    )?);
    let approved = NativeToolContext {
        approval_request_id: Some(&request.request_id),
        now_ms: 120,
        ..ctx
    };
    for (cwd, param, limit) in [
        (".", arg, None),
        ("nested", "/?", None),
        ("nested", arg, Some(16)),
    ] {
        assert!(matches!(
            query(&mut f.tools, &approved, cwd, param, limit),
            Err(NativeToolError::ApprovalMismatch)
        ));
    }
    let text = command_output(query(&mut f.tools, &approved, "nested", arg, None)?)?;
    assert!(text.starts_with("exit_code=0 elapsed_ms="));
    assert!(text.contains(r"nested\Cargo.toml"));
    assert!(matches!(
        query(&mut f.tools, &approved, "nested", arg, None)?,
        NativeToolResult::Denied {
            reason: PermissionReason::ApprovalRejected
        }
    ));
    Ok(())
}

#[cfg(windows)]
#[test]
fn edit_and_shell_real_output_limits_and_denials() -> Test {
    let mut f = fixture()?;
    let ctx = context(AgentMode::FullAuto);
    let text = command_output(query(&mut f.tools, &ctx, ".", "/?", Some(32))?)?;
    assert!(text.starts_with("exit_code=0 elapsed_ms="));
    assert!(text.contains("[truncated]") && text.len() <= 112);
    let miss = command_output(query(&mut f.tools, &ctx, ".", ".:README.md", None)?)?;
    assert!(miss.starts_with("exit_code=1 ") && miss.contains("stderr:"));
    assert!(matches!(
        query(&mut f.tools, &context(AgentMode::Ask), ".", "/?", None)?,
        NativeToolResult::Denied {
            reason: PermissionReason::HighRiskOperation
        }
    ));
    let limited = NativeToolContext {
        can_intercept_effects: false,
        ..context(AgentMode::FullAuto)
    };
    assert!(matches!(
        query(&mut f.tools, &limited, ".", "/?", None)?,
        NativeToolResult::Denied {
            reason: PermissionReason::UnsupportedAutomaticControl
        }
    ));
    for (p, arg) in [
        ("", ""),
        ("cmd", "/c"),
        ("powershell", "-Command"),
        ("sh", "-c"),
        ("script.bat", ""),
        // cargo test and git status now require command approval. Their
        // command-runner and configuration escape hatches remain denied.
        ("cargo", "unlisted-plugin"),
        ("git", "-c"),
        ("where.exe", "..:file"),
        ("where", "*"),
        ("where", ".:Cargo.toml & more"),
        ("where", "/?\0"),
        ("where\0", "/?"),
        ("./where", "/?"),
        ("del", "file"),
        ("where", "C:/file"),
    ] {
        assert!(blocked(f.tools.run_workspace_command(
            &ctx,
            p,
            vec![arg.into()],
            None,
            None,
            None
        )));
    }
    for path in [
        PathBuf::from("../escape"),
        f.work.with_file_name("store"),
        f.work.to_owned(),
        "dir/..".into(),
        ".git".into(),
        "bad\0path".into(),
        "missing".into(),
    ] {
        assert!(blocked(f.tools.run_workspace_command(
            &ctx,
            "where",
            vec!["/?".into()],
            Some(path),
            None,
            None
        )));
    }
    for (ms, limit) in [(0, 1), (120_001, 1), (50, 256 * 1024 + 1), (500, 0)] {
        assert!(blocked(f.tools.run_workspace_command(
            &ctx,
            "where",
            vec!["/?".into()],
            None,
            Some(ms),
            Some(limit)
        )));
    }
    let cancelled = context(AgentMode::FullAuto);
    cancelled.cancellation.cancel();
    assert!(matches!(
        query(&mut f.tools, &cancelled, ".", "/?", None),
        Err(NativeToolError::Cancelled)
    ));
    assert!(matches!(
        f.tools
            .run_workspace_command(&ctx, "where", vec!["/?".into()], None, Some(1), None),
        Err(NativeToolError::TimedOut)
    ));
    Ok(())
}
