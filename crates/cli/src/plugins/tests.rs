use super::*;

#[test]
fn accepts_order_independent_options_with_scope_and_workspace_defaults() {
    assert!(matches!(
        parse(&["init", "demo"]),
        Some(Options {
            operation: Operation::Init("demo", Scope::Workspace, false),
            workspace: None,
            json: false
        })
    ));
    assert!(matches!(
        parse(&[
            "init",
            "demo",
            "--force",
            "--workspace",
            "a b",
            "--scope",
            "global"
        ]),
        Some(Options {
            operation: Operation::Init("demo", Scope::Global, true),
            workspace: Some("a b"),
            json: false
        })
    ));
    for (action, expected) in [
        ("enable", Some(true)),
        ("disable", Some(false)),
        ("reset", None),
    ] {
        let Some(Options {
            operation: Operation::Set("demo", state),
            workspace: Some("."),
            json: true,
        }) = parse(&[action, "demo", "--json", "--workspace", "."])
        else {
            panic!("expected {action} with a workspace and JSON output");
        };
        assert_eq!(state, expected);
    }
}

#[test]
fn rejects_missing_extra_duplicate_and_misplaced_options() {
    for args in [
        &[][..],
        &["show"],
        &["list", "id"],
        &["init"],
        &["enable"],
        &["reset"],
        &["list", "--workspace"],
        &["list", "--workspace", "--json"],
        &["list", "--workspace", ""],
        &["list", "--workspace", "  "],
        &["init", "demo", "--workspace", "bad\npath"],
        &["list", "--json", "--json"],
        &["reset", "demo", "--workspace", "x", "--workspace", "y"],
        &["disable", "demo", "--scope", "global"],
        &["enable", "demo", "--force"],
        &["init", "demo", "--scope"],
        &["init", "demo", "--scope", "local"],
        &["init", "demo", "--scope", "global", "--scope", "workspace"],
        &["init", "demo", "--json"],
        &["init", "demo", "--force", "--force"],
    ] {
        assert!(parse(args).is_none(), "accepted {args:?}");
    }
}

#[test]
fn reserved_devices_are_rejected_case_insensitively_on_all_platforms() {
    for name in ["CoN", "PrN", "aUx", "NuL", "com0", "Com9", "LPT1", "lpt9"] {
        assert!(scaffold::reserved(name), "{name}");
    }
    for name in ["console", "nul2", "com10", "LPT_1"] {
        assert!(!scaffold::reserved(name), "{name}");
    }
}

#[test]
fn identifiers_are_short_ascii_components() {
    assert!(identifier("A_b-1"));
    assert!(identifier(&"x".repeat(64)));
    for name in [
        "",
        ".",
        "..",
        "../x",
        "x/y",
        "x\\y",
        "x:y",
        "x\0",
        "x\n",
        "插件",
        "--force",
        &"x".repeat(65),
    ] {
        assert!(!identifier(name), "accepted {name:?}");
    }
}
