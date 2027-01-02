use super::*;

fn invalid(args: &[&str]) {
    assert_eq!(
        dispatch(args, |_| panic!("unexpected dispatch for {}", args[0])),
        ExitCode::from(2),
        "invalid {} invocation",
        args[0]
    );
}

#[test]
fn memory_requires_one_bounded_title_and_body_and_canonical_ids() {
    let title = "字".repeat(96);
    let body = "📌".repeat(2048);
    assert!(parse(&["memory", "add", &title, "--content", &body]).is_some());
    assert!(parse(&["memory", "add", "rules", "--content", "- one\n- two\t!"]).is_some());
    for args in [
        &["add"][..],
        &["add", "title"],
        &["add", "", "--content", "text"],
        &["add", " \t", "--content", "text"],
        &["add", "a\nb", "--content", "text"],
        &["add", "a", "--content", " \n "],
        &["add", "a", "--content", "\u{1b}text"],
        &["add", "a", "--content", "ab\u{202e}cd"],
        &["add", &format!("{title}x"), "--content", "text"],
        &["add", "title", "--content", &format!("{body}x")],
        &["add", "title", "--content", "--json"],
        &["add", "--pinned", "--content", "text"],
        &["add", "a", "--content", "b", "--content", "c"],
        &["add", "a", "--pinned", "--content", "b", "--pinned"],
        &["add", "a", "--disabled", "--disabled", "--content", "b"],
        &["add", "a", "--content", "b", "--apply"],
        &["pin", "1", "--content", "body"],
        &["unpin", "0"],
        &["enable", "01"],
        &["disable", "4294967296"],
        &["remove", "-1"],
        &["remove", "1", "2"],
        &["remove", "1", "--workspace", "0"],
        &["list", "--pinned"],
    ] {
        invalid(&[&["memory"][..], args].concat());
    }
}

#[test]
fn search_and_prompts_enforce_byte_limits_and_unique_options() {
    let max_query = format!("{}x", "字".repeat(85));
    assert!(matches!(
        parse(&["search", &max_query, "--text", "--limit", "100", "--workspace", "7"]),
        Some(Action::Search { query, workspace_id: Some(7), limit: 100, text: true }) if query == max_query
    ));
    assert!(matches!(
        parse(&["search", "x"]),
        Some(Action::Search {
            query: "x",
            workspace_id: None,
            limit: 20,
            text: false
        })
    ));
    assert!(matches!(
        parse(&["prompts", "--workspace", "7"]),
        Some(Action::Catalog(Command::PromptTemplates {
            workspace_id: Some(7)
        }))
    ));
    for args in [
        &["search"][..],
        &["search", ""],
        &["search", "..."],
        &["search", "x\0"],
        &["search", "--text"],
        &["search", &format!("{max_query}x")],
        &["search", "x", "other"],
        &["search", "x", "--limit"],
        &["search", "x", "--workspace"],
        &["search", "x", "--limit", "1", "--limit", "2"],
        &["search", "x", "--workspace", "1", "--workspace", "2"],
        &["search", "x", "--unknown"],
        &["prompts", "--workspace"],
        &["prompts", "--workspace", "1", "--workspace", "2"],
        &["prompts", "--text"],
    ] {
        invalid(args);
    }
    for n in ["", "-1", "+1", "0", "01", "1x", "4294967296"] {
        invalid(&["search", "x", "--limit", n]);
        invalid(&["search", "x", "--workspace", n]);
        invalid(&["prompts", "--workspace", n]);
        invalid(&["git", "branches", n]);
        invalid(&["git", "remotes", n]);
        invalid(&["git", "switch", n, "next"]);
        invalid(&["git", "push", n, "origin", "main", "next"]);
    }
}

#[test]
fn shortcuts_preserve_spelling_and_reject_invalid_or_colliding_bindings() {
    assert!(
        matches!(parse(&["shortcuts", "set", "go.next=cTrL+Shift+Enter", "zoom=Ctrl+=", "help=F24"]),
        Some(Action::Catalog(Command::SetShortcuts { shortcuts: Some(items) }))
            if items[0].chord == "cTrL+Shift+Enter" && items[1].chord == "Ctrl+=" && items[2].action == "help")
    );
    for pair in [
        "broken",
        "=F1",
        "-a=F1",
        "a b=F1",
        "x=Ctrl+ K",
        "x=Shift+K",
        "x=Ctrl",
        "x=Ctrl+Ctrl+K",
        "x=Ctrl++K",
        "x=Ctrl+K=F1",
        "x=K",
        "x=F0",
        "x=F01",
        "x=F25",
        "x=Ctrl+Unknown",
        "x=Win+K",
        "x=Ctrl+\0",
        &format!("{}=F1", "a".repeat(65)),
        &format!("x={}", "k".repeat(49)),
    ] {
        invalid(&["shortcuts", "set", pair]);
    }
    invalid(&["shortcuts", "set", "x=F1", "X=F2"]);
    invalid(&["shortcuts", "set", "x=Ctrl+Alt+K", "y=alt+CTRL+k"]);
    invalid(&["shortcuts", "unset"]);
    let items: Vec<_> = ["Ctrl", "Alt", "Meta", "Ctrl+Alt", "Ctrl+Meta", "Shift"]
        .iter()
        .flat_map(|m| (1..=24).map(move |k| (m, k)))
        .take(129)
        .enumerate()
        .map(|(i, (m, k))| format!("item-{i}={m}+F{k}"))
        .collect();
    let mut args = vec!["shortcuts", "set"];
    args.extend(items.iter().map(String::as_str));
    invalid(&args);
    args.pop();
    assert!(parse(&args).is_some());
}

#[test]
fn git_rejects_invalid_operands_missing_confirmation_and_extra_decisions() {
    for args in [
        &["git"][..],
        &["git", "unknown"],
        &["git", "branches"],
        &["git", "branches", "1", "--deny"],
        &["git", "remotes"],
        &["git", "summary", "chat-1"],
        &["git", "summary", "chat-1", "t", "--approve"],
        &["git", "switch", "1"],
        &["git", "switch", "1", "b", "--create", "--create"],
        &["git", "switch", "1", "b", "--approve", "--create"],
        &["git", "commit", "chat-1", "t"],
        &["git", "commit", "chat-1", "t", "--message"],
        &["git", "merge", "chat-1", "t"],
        &["git", "discard", "chat-1", "t"],
        &["git", "discard", "chat-1", "t", "--confirm", "--confirm"],
        &["git", "push", "1", "origin", "main"],
    ] {
        invalid(args);
    }
    for id in [
        "",
        " ",
        "chat-0",
        "chat-01",
        "chat-4294967296",
        "other",
        "--force",
    ] {
        invalid(&["git", "summary", id, "t"]);
        invalid(&["git", "commit", id, "t", "--message", "msg"]);
        invalid(&["git", "merge", id, "t", "main"]);
        invalid(&["git", "discard", id, "t", "--confirm"]);
    }
    for turn in ["", " ", "--approve", "../t", "t\n", &"t".repeat(97)] {
        invalid(&["git", "summary", "chat-1", turn]);
        invalid(&["git", "commit", "chat-1", turn, "--message", "msg"]);
        invalid(&["git", "merge", "chat-1", turn, "main"]);
        invalid(&["git", "discard", "chat-1", turn, "--confirm"]);
    }
    for branch in [
        "",
        " ",
        "--force",
        "head",
        "FLINT/task",
        "a..b",
        "a/",
        "/b",
        "a//b",
        "a/.b",
        "a.",
        "a.lock",
        "x:y",
        "a b",
        &"x".repeat(201),
    ] {
        invalid(&["git", "switch", "1", branch]);
        invalid(&["git", "merge", "chat-1", "t", branch]);
        invalid(&["git", "push", "1", "origin", branch, "main"]);
        invalid(&["git", "push", "1", "origin", "main", branch]);
    }
    for name in [
        "",
        ".",
        "a..b",
        "--force",
        "a/b",
        "a:b",
        "a b",
        &"r".repeat(129),
    ] {
        invalid(&["git", "push", "1", name, "main", "next"]);
    }
    for msg in ["", " \n", "--deny", "a\rb", &"a".repeat(4097)] {
        invalid(&["git", "commit", "chat-1", "t", "--message", msg]);
    }
    assert!(
        parse(&[
            "git",
            "commit",
            "chat-1",
            "t",
            "--message",
            &"a".repeat(4096)
        ])
        .is_some()
    );
    assert!(matches!(
        parse(&["git", "switch", "1", "topic/修复"]),
        Some(Action::Review {
            proposal: Command::GitSwitchBranch { create: false, .. },
            approve: false
        })
    ));
}

#[test]
fn mcp_parses_scoped_options_and_rejects_invalid_or_ambiguous_registration() -> Result<()> {
    let exe = env::current_exe()?;
    let path = exe.to_str().expect("program path");
    let base = ["mcp", "register", "calc-1", path];
    for (suffix, expected) in [
        (&[][..], false),
        (&["--approve"], true),
        (&["--deny"], false),
    ] {
        let args = [
            &base[..],
            &[
                "--arg",
                "--stdio",
                "--workspace",
                "7",
                "--read-only",
                "--arg",
                "local",
            ],
            suffix,
        ]
        .concat();
        assert!(
            matches!(parse(&args), Some(Action::Review { proposal: Command::RegisterMcp { server }, approve })
            if approve == expected && server.id == "calc-1" && server.workspace_id == Some(7)
            && server.program == path && server.read_only && server.arguments == ["--stdio", "local"])
        );
    }
    for args in [
        &["mcp"][..],
        &["mcp", "unknown"],
        &["mcp", "remove"],
        &["mcp", "remove", "calc", "--approve"],
        &["mcp", "remove", "calc", "--confirm", "--deny"],
        &["mcp", "register"],
        &["mcp", "register", "calc"],
        &["mcp", "register", "calc", ""],
        &["mcp", "register", "calc", &format!("{path}\n")],
        &[
            "mcp",
            "register",
            "calc",
            &format!("{path}{}", "a".repeat(4096)),
        ],
    ] {
        invalid(args);
    }
    for id in ["", "-bad", "a_b", "a b", &"x".repeat(21)] {
        invalid(&["mcp", "register", id, path]);
        invalid(&["mcp", "remove", id, "--confirm"]);
    }
    for options in [
        &["--workspace"][..],
        &["--workspace", "0"],
        &["--workspace", "1", "--workspace", "2"],
        &["--read-only", "--read-only"],
        &["--unknown"],
        &["--arg"],
        &["--arg", ""],
        &["--arg", ".."],
        &["--arg", "a/b"],
        &["--arg", "a b"],
        &["--arg", &"a".repeat(257)],
        &["--arg", "--read-only"],
        &["--arg", "--workspace"],
        &["--arg", "--arg"],
        &["--arg", "--approve"],
        &["--arg", "--deny"],
        &["--arg", "--approve", "--deny"],
        &["--approve", "--deny"],
        &["--approve", "--approve"],
        &["--deny", "--deny"],
        &["--approve", "--read-only"],
    ] {
        invalid(&[&base[..], options].concat());
    }
    let mut args = base.to_vec();
    args.extend(["--arg", "x"].repeat(32));
    assert!(parse(&args).is_some());
    args.extend(["--arg", "y"]);
    invalid(&args);
    Ok(())
}
