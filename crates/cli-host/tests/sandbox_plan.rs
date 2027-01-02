use flint_cli_host::{SandboxCapability, SandboxConfig, SandboxMode, SandboxPlan};
use serde_json::json;
use std::io::{self, ErrorKind};

const WORKSPACE: &str = "/work/project";
const PROGRAM: &str = "/usr/bin/tool";

fn linux() -> SandboxCapability {
    SandboxCapability {
        os: "linux".into(),
        bwrap_available: true,
        bwrap_version: Some("bubblewrap 0.8.0".into()),
        has_lib64: true,
    }
}

fn missing(os: &str) -> SandboxCapability {
    SandboxCapability {
        os: os.into(),
        bwrap_available: false,
        bwrap_version: None,
        has_lib64: false,
    }
}

fn isolated() -> SandboxConfig {
    SandboxConfig {
        mode: SandboxMode::Bubblewrap,
        ..SandboxConfig::default()
    }
}

fn plan(config: SandboxConfig) -> SandboxPlan {
    config
        .plan(&linux(), WORKSPACE, PROGRAM, &[])
        .expect("valid plan")
}

fn rejected(path: &str) {
    let error = isolated()
        .plan(&linux(), path, PROGRAM, &[])
        .expect_err("invalid workspace");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
}

#[test]
fn direct_is_the_default_even_with_bwrap_installed() {
    let config = SandboxConfig::default();
    assert!(!config.allow_network && !config.allow_fallback_to_direct);
    let direct = plan(config);
    assert_eq!(direct.mode(), SandboxMode::Direct);
    assert!(!direct.fell_back());
    assert_eq!(direct.program(), PROGRAM);
    assert!(direct.args().is_empty());
}

#[test]
fn direct_preserves_target_arguments_without_a_wrapper() -> io::Result<()> {
    let args = ["--example".into(), "two words".into(), String::new()];
    let direct = SandboxConfig::default().plan(&missing("linux"), WORKSPACE, PROGRAM, &args)?;
    assert_eq!(direct.args(), args);
    Ok(())
}

#[test]
fn linux_argv_is_stable_and_ordered() {
    let first = plan(isolated());
    assert_eq!(first, plan(isolated()));
    assert_eq!(first.mode(), SandboxMode::Bubblewrap);
    assert!(!first.fell_back());
    assert_eq!(first.program(), "/usr/bin/bwrap");
    assert_eq!(
        first.args(),
        [
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--die-with-parent",
            "--new-session",
            "--unshare-net",
            "--ro-bind",
            "/usr",
            "/usr",
            "--ro-bind",
            "/bin",
            "/bin",
            "--ro-bind",
            "/lib",
            "/lib",
            "--ro-bind",
            "/lib64",
            "/lib64",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--tmpfs",
            "/tmp",
            "--bind",
            WORKSPACE,
            WORKSPACE,
            "--chdir",
            WORKSPACE,
            "--",
            PROGRAM,
        ]
    );
}

#[test]
fn default_network_is_isolated_and_resolver_is_absent() {
    let closed = plan(isolated());
    assert!(closed.args().iter().any(|s| s == "--unshare-net"));
    assert!(!closed.args().iter().any(|s| s.starts_with("/etc")));
}

#[test]
fn allowing_network_only_changes_net_namespace_and_resolver() {
    let open = plan(SandboxConfig {
        allow_network: true,
        ..isolated()
    });
    assert!(
        open.args()
            .windows(3)
            .any(|w| w == ["--ro-bind", "/etc/resolv.conf", "/etc/resolv.conf"])
    );
    let mut expected = plan(isolated()).args().to_vec();
    expected.retain(|s| s != "--unshare-net");
    let proc = expected.iter().position(|s| s == "--proc").expect("proc");
    expected.splice(
        proc..proc,
        ["--ro-bind", "/etc/resolv.conf", "/etc/resolv.conf"].map(String::from),
    );
    assert_eq!(open.args(), expected);
}

#[test]
fn system_bindings_are_read_only_and_never_include_root() {
    let sandbox = plan(isolated());
    for path in ["/usr", "/bin", "/lib", "/lib64"] {
        assert!(
            sandbox
                .args()
                .windows(3)
                .any(|w| w == ["--ro-bind", path, path])
        );
    }
    assert!(!sandbox.args().iter().any(|s| s == "/"));
}

#[test]
fn missing_lib64_does_not_produce_an_unusable_bind() -> io::Result<()> {
    let host = SandboxCapability {
        has_lib64: false,
        ..linux()
    };
    let sandbox = isolated().plan(&host, WORKSPACE, PROGRAM, &[])?;
    assert!(!sandbox.args().iter().any(|s| s == "/lib64"));
    assert!(
        sandbox
            .args()
            .windows(3)
            .any(|w| w == ["--ro-bind", "/lib", "/lib"])
    );
    Ok(())
}

#[test]
fn only_workspace_is_writable_and_it_is_the_child_cwd() {
    let sandbox = plan(isolated());
    let binds: Vec<_> = sandbox
        .args()
        .windows(3)
        .filter(|w| w[0] == "--bind")
        .collect();
    assert_eq!(binds.len(), 1);
    assert_eq!(binds[0], ["--bind", WORKSPACE, WORKSPACE]);
    assert!(
        sandbox
            .args()
            .windows(2)
            .any(|w| w == ["--chdir", WORKSPACE])
    );
}

#[test]
fn tmpfs_precedes_a_nested_temporary_workspace() -> io::Result<()> {
    let sandbox = isolated().plan(&linux(), "/tmp/project", PROGRAM, &[])?;
    assert!(
        sandbox
            .args()
            .windows(5)
            .any(|w| w == ["--tmpfs", "/tmp", "--bind", "/tmp/project", "/tmp/project"])
    );
    Ok(())
}

#[test]
fn unicode_spaces_and_punctuation_do_not_split_the_workspace() -> io::Result<()> {
    let path = "/work/项目 A ($x) ' --flag";
    let sandbox = isolated().plan(&linux(), path, PROGRAM, &[])?;
    assert!(
        sandbox
            .args()
            .windows(5)
            .any(|w| w == ["--bind", path, path, "--chdir", path])
    );
    Ok(())
}

#[test]
fn target_options_follow_the_separator_verbatim() -> io::Result<()> {
    let args = ["--", "--bind", "--unshare-net", "a b", "$x", ""].map(String::from);
    for allow_network in [false, true] {
        let config = SandboxConfig {
            allow_network,
            ..isolated()
        };
        let baseline = plan(config);
        let sandbox = config.plan(&linux(), WORKSPACE, PROGRAM, &args)?;
        let (prefix, target) = sandbox.args().split_at(baseline.args().len());
        assert_eq!(prefix, baseline.args());
        assert!(prefix.ends_with(&["--".to_owned(), PROGRAM.to_owned()]));
        assert_eq!(target, args);
    }
    Ok(())
}

#[test]
fn rejects_root_and_repeated_slash_aliases() {
    for path in ["/", "//", "///", "/.", "/./", "/work/.."] {
        rejected(path);
    }
}

#[test]
fn rejects_empty_and_relative_workspaces() {
    for path in ["", ".", "..", "workspace", "./workspace", "../work"] {
        rejected(path);
    }
}

#[test]
fn option_names_are_not_workspace_or_program_paths() {
    for (config, host) in [
        (SandboxConfig::default(), linux()),
        (isolated(), linux()),
        (
            SandboxConfig {
                allow_fallback_to_direct: true,
                ..isolated()
            },
            missing("linux"),
        ),
    ] {
        for option in ["-", "--", "--help", "--bind"] {
            for (workspace, program) in [(option, PROGRAM), (WORKSPACE, option)] {
                let err = config
                    .plan(&host, workspace, program, &[])
                    .expect_err("absolute path required");
                assert_eq!(err.kind(), ErrorKind::InvalidInput);
            }
        }
        assert!(config.plan(&host, "/work/-repo", "/bin/-tool", &[]).is_ok());
    }
}

#[test]
fn rejects_parent_and_noncanonical_components() {
    for path in ["/work/../etc", "/work/./repo", "/work//repo", "/work/"] {
        rejected(path);
    }
}

#[test]
fn rejects_nul_in_workspace() {
    rejected("/work/\0dir");
}

#[test]
fn rejects_ascii_and_unicode_controls() {
    for path in ["/x\nx", "/x\r", "/x\t", "/x\u{1b}", "/x\u{7f}", "/x\u{85}"] {
        rejected(path);
    }
}

#[test]
fn rejects_non_posix_paths_for_linux_on_any_host() {
    for path in [r"C:\work", r"\\server\share", r"\work"] {
        rejected(path);
    }
}

#[test]
fn writable_mount_cannot_cover_system_mounts() {
    for path in [
        "/usr",
        "/usr/local",
        "/bin",
        "/lib",
        "/lib64",
        "/etc",
        "/proc",
        "/dev",
        "/tmp",
    ] {
        rejected(path);
    }
    assert!(
        isolated()
            .plan(&linux(), "/usr-project", PROGRAM, &[])
            .is_ok()
    );
}

#[test]
fn rejects_relative_or_malformed_executable() {
    for path in ["tool", "/", "/bin/../tool", "/tool\n", "/bin/\0tool"] {
        let err = isolated()
            .plan(&linux(), WORKSPACE, path, &[])
            .expect_err("invalid program");
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }
}

#[test]
fn rejects_nul_in_target_argv_in_both_modes() {
    for config in [SandboxConfig::default(), isolated()] {
        assert!(
            config
                .plan(&linux(), WORKSPACE, PROGRAM, &["a\0b".into()])
                .is_err()
        );
    }
}

#[test]
fn no_implicit_fallback_on_any_os() {
    for os in ["linux", "macos", "windows"] {
        let err = isolated()
            .plan(&missing(os), WORKSPACE, PROGRAM, &[])
            .expect_err("required");
        assert_eq!(err.kind(), ErrorKind::Unsupported);
    }
}

#[test]
fn non_linux_does_not_enable_bwrap_from_an_availability_flag() {
    let host = SandboxCapability {
        os: "macos".into(),
        ..linux()
    };
    assert!(isolated().plan(&host, WORKSPACE, PROGRAM, &[]).is_err());
}

#[test]
fn network_consent_does_not_authorize_fallback() {
    let config = SandboxConfig {
        allow_network: true,
        ..isolated()
    };
    assert!(
        config
            .plan(&missing("linux"), WORKSPACE, PROGRAM, &[])
            .is_err()
    );
}

#[test]
fn explicit_fallback_is_visible_and_preserves_the_invocation() -> io::Result<()> {
    let config = SandboxConfig {
        allow_fallback_to_direct: true,
        ..isolated()
    };
    let args = ["--flag".into(), "two words".into()];
    for os in ["linux", "macos", "windows"] {
        let fallback = config.plan(&missing(os), WORKSPACE, PROGRAM, &args)?;
        assert_eq!(fallback.mode(), SandboxMode::Direct);
        assert!(fallback.fell_back());
        assert_eq!(fallback.program(), PROGRAM);
        assert_eq!(fallback.args(), args);
    }
    Ok(())
}

#[test]
fn fallback_permission_never_skips_available_isolation() {
    let sandbox = plan(SandboxConfig {
        allow_fallback_to_direct: true,
        ..isolated()
    });
    assert_eq!(sandbox, plan(isolated()));
}

#[test]
fn fallback_does_not_rescue_invalid_mounts() {
    let config = SandboxConfig {
        allow_fallback_to_direct: true,
        ..isolated()
    };
    for path in ["/", "/etc", "work", "/a/..", "/work\0"] {
        let err = config
            .plan(&missing("linux"), path, PROGRAM, &[])
            .expect_err("invalid path");
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }
}

#[test]
fn config_round_trips_with_restrictive_flag_defaults() -> serde_json::Result<()> {
    let config: SandboxConfig = serde_json::from_value(json!({"mode":"bubblewrap"}))?;
    assert_eq!(config, isolated());
    let config = SandboxConfig {
        allow_network: true,
        allow_fallback_to_direct: true,
        ..config
    };
    assert_eq!(
        serde_json::from_slice::<SandboxConfig>(&serde_json::to_vec(&config)?)?,
        config
    );
    Ok(())
}

#[test]
fn misspelled_policy_fields_or_modes_fail_closed() {
    for value in [
        json!({"mode":"unknown"}),
        json!({"mdoe":"bubblewrap"}),
        json!({"allow_network":"true"}),
    ] {
        assert!(serde_json::from_value::<SandboxConfig>(value).is_err());
    }
}

#[test]
fn serialized_plan_keeps_arguments_separate_and_records_fallback() -> io::Result<()> {
    let config = SandboxConfig {
        allow_fallback_to_direct: true,
        ..isolated()
    };
    let direct = config.plan(&missing("linux"), WORKSPACE, PROGRAM, &["a b".into()])?;
    assert_eq!(
        serde_json::to_value(&direct)?,
        json!({
            "mode":"direct", "fell_back":true, "program":PROGRAM,
            "args":["a b"], "workspace":WORKSPACE
        })
    );
    Ok(())
}

#[test]
fn probe_reports_host_and_consistent_version_without_requiring_bwrap() -> serde_json::Result<()> {
    let host = SandboxCapability::probe();
    assert_eq!(host.os, std::env::consts::OS);
    assert_eq!(
        host.bwrap_available,
        host.bwrap_version.as_ref().is_some_and(|s| !s.is_empty())
    );
    if host.os != "linux" {
        assert_eq!(host, missing(std::env::consts::OS));
    }
    assert_eq!(
        serde_json::from_slice::<SandboxCapability>(&serde_json::to_vec(&host)?)?,
        host
    );
    Ok(())
}

#[test]
fn local_direct_command_sets_cwd_and_keeps_argv() -> io::Result<()> {
    let cwd = std::env::current_dir()?;
    let exe = std::env::current_exe()?;
    let args = ["two words".into(), "--option".into()];
    let direct = SandboxConfig::default().plan(
        &missing(std::env::consts::OS),
        cwd.to_str().expect("UTF-8 workspace"),
        exe.to_str().expect("UTF-8 program"),
        &args,
    )?;
    let cmd = direct.command()?;
    assert_eq!(cmd.get_program(), exe);
    assert_eq!(cmd.get_current_dir(), Some(cwd.as_path()));
    assert!(cmd.get_args().eq(args.iter().map(std::ffi::OsStr::new)));
    Ok(())
}

#[cfg(not(target_os = "linux"))]
#[test]
fn simulated_linux_capability_cannot_enable_a_local_bwrap_command() {
    let err = plan(isolated()).command().expect_err("unsupported host");
    assert_eq!(err.kind(), ErrorKind::Unsupported);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_command_checks_the_same_workspace_with_or_without_bwrap() -> io::Result<()> {
    let scratch = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(scratch)?;
    let workspace = scratch.canonicalize()?;
    let alias = workspace.join(format!(".flint-sandbox-alias-{}", std::process::id()));
    let config = SandboxConfig {
        allow_fallback_to_direct: true,
        ..isolated()
    };
    let args = ["--bind".to_owned(), "two words".to_owned()];
    for host in [linux(), missing("linux")] {
        let plan_for = |path: &std::path::Path| {
            config.plan(&host, path.to_str().expect("UTF-8 path"), PROGRAM, &args)
        };
        let valid = plan_for(&workspace)?;
        let command = valid.command()?;
        assert_eq!(valid.fell_back(), !host.bwrap_available);
        assert_eq!(command.get_program(), valid.program());
        assert_eq!(command.get_current_dir(), Some(workspace.as_path()));
        assert!(
            command
                .get_args()
                .eq(valid.args().iter().map(std::ffi::OsStr::new))
        );

        let pending = plan_for(&alias)?;
        std::os::unix::fs::symlink("/", &alias)?;
        let result = pending.command();
        std::fs::remove_file(&alias)?;
        assert_eq!(result.expect_err("symlink").kind(), ErrorKind::InvalidInput);

        let file = plan_for(&std::env::current_exe()?)?;
        assert_eq!(
            file.command().expect_err("file").kind(),
            ErrorKind::InvalidInput
        );
    }
    Ok(())
}
