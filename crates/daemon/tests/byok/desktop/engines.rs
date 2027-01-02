use super::*;
use flint_protocol::{CliEngineKind as Kind, CliEngineProfile};
use std::{env, process::Command as Process, time::Instant};

fn request_approval(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    prompt: &str,
) -> Result<Command, Box<dyn std::error::Error>> {
    client.command(&Command::SendCli {
        session_id: cursor.session_id.clone(),
        turn_id: turn.into(),
        prompt: prompt.into(),
    })?;
    pending_approval(client, cursor, turn, prompt)
}

fn pending_approval(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    prompt: &str,
) -> Result<Command, Box<dyn std::error::Error>> {
    let mut request = None;
    workflow(client, cursor, |payload| match payload {
        Payload::ApprovalRequested {
            request_id,
            operation,
            arguments,
            ..
        } => {
            assert_eq!(operation, "cli_engine");
            assert!(!arguments.iter().any(|a| a.contains(prompt)));
            request = Some(request_id);
            true
        }
        Payload::TextDelta { .. } => panic!("unapproved output"),
        _ => false,
    })?;
    Ok(Command::Control {
        session_id: cursor.session_id.clone(),
        command: BackendControl::Reply {
            task_id: turn.into(),
            request_id: request.ok_or("missing approval")?,
            approved: true,
        },
    })
}

fn start(
    client: &mut LocalHistoryClient,
    cursor: &mut SessionCursor,
    turn: &str,
    prompt: &str,
) -> Test {
    let reply = request_approval(client, cursor, turn, prompt)?;
    client.command(&reply)?;
    Ok(())
}

fn select(id: &str) -> Command {
    Command::SelectSessionCliEngine {
        session_id: "chat-1".into(),
        profile_id: Some(id.into()),
    }
}

// Exercise discovery in a child process without exposing any installed CLIs.
fn isolated_probe(tmp: &Path, bin: &Path) -> Test {
    assert!(
        Process::new(env::current_exe()?)
            .args([
                "--exact",
                thread::current().name().ok_or("test name")?,
                "--nocapture"
            ])
            .env("FLINT_ENGINE_FIXTURE", tmp)
            .env("PATH", bin)
            .env("APPDATA", tmp.join("roaming"))
            .env("LOCALAPPDATA", tmp.join("local"))
            .env("USERPROFILE", tmp.join("home"))
            .status()?
            .success()
    );
    assert!(tmp.join("tested").is_file());
    Ok(())
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{os::windows::fs::OpenOptionsExt, path::PathBuf};

    fn save(path: &Path, kind: Kind, detected_version: Option<String>) -> Command {
        Command::SaveCliEngineProfile {
            profile: CliEngineProfile {
                id: "codex".into(),
                name: "Codex".into(),
                kind,
                program: path.to_string_lossy().into_owned(),
                args: vec![],
                detected_version,
                verified_digest_short: None,
                enabled: true,
            },
        }
    }

    fn check_codex(client: &mut LocalHistoryClient, expected: Option<(&Path, &str)>) -> Test {
        let (expected, version) = expected.unzip();
        let Reply::DetectedCliEngines { engines } = client.command(&Command::ProbeCliEngines {})?
        else {
            panic!("probe")
        };
        let codex = engines
            .iter()
            .find(|e| e.kind == Kind::Codex)
            .ok_or("Codex")?;
        assert_eq!(
            codex.available,
            expected.is_some(),
            "{:?}",
            codex.program_path
        );
        assert_eq!(codex.version_hint.as_deref(), version);
        let expected = expected.map(Path::canonicalize).transpose()?;
        let detected = codex.program_path.as_deref().map(Path::new);
        assert_eq!(detected, expected.as_deref().map(dunce::simplified));
        if let Some(path) = detected {
            let Reply::Settings { settings } =
                client.command(&save(path, Kind::Codex, codex.version_hint.clone()))?
            else {
                panic!("save")
            };
            let profile = settings.cli_engines.first().ok_or("saved CLI")?;
            assert_eq!(profile.detected_version.as_deref(), version);
            assert_eq!(Some(&profile.program), codex.program_path.as_ref());
            let digest = blake3::hash(&fs::read(path)?).to_hex();
            assert_eq!(
                profile.verified_digest_short.as_deref(),
                Some(&digest[..12])
            );
        }
        Ok(())
    }

    #[test]
    fn cancel_probe_during_image_check() -> Test {
        let tmp = tempfile::tempdir()?;
        let store = tmp.path().join("store");
        fs::create_dir(&store)?;
        let path = tmp.path().join("codex.exe");
        ENGINE_FIXTURE.install(&path)?;
        // Let admission start, then cancel before the image is fully hashed.
        let started = std::cell::Cell::new(false);
        let result = flint_core::PinnedCli::probe_profile(
            &store.canonicalize()?,
            &path.canonicalize()?,
            Instant::now() + std::time::Duration::from_secs(4),
            || started.replace(true),
        );
        assert_eq!(result, Err("verification admission stopped"));
        Ok(())
    }

    #[test]
    fn npm_native_engines() -> Test {
        let Some(tmp) = env::var_os("FLINT_ENGINE_FIXTURE") else {
            let tmp = tempfile::tempdir()?;
            let outside = tmp.path().join("outside");
            fs::create_dir(&outside)?;
            ENGINE_FIXTURE.install(&outside.join("codex.exe"))?;
            let source = tmp.path().join("slow.rs");
            fs::write(
                &source,
                r#"fn main() {
                    assert!(std::env::args().skip(1).eq(["--version"]));
                    std::thread::sleep(std::time::Duration::from_millis(1100));
                    println!("fixture 1.2.3-alpha.4");
                }"#,
            )?;
            Fixture::compile(source.to_str().ok_or("fixture path")?)
                .install(&tmp.path().join("slow.exe"))?;
            // A junction needs no create-symbolic-link privilege. Only fixed
            // fixture names are passed to mklink, never a discovered program.
            let output = Process::new("cmd")
                .current_dir(tmp.path())
                .args(["/D", "/C", "mklink", "/J", "linked", "outside"])
                .output()?;
            assert!(output.status.success(), "create fixture junction");
            return isolated_probe(tmp.path(), &tmp.path().join("project"));
        };
        let tmp = PathBuf::from(tmp);
        let image = tmp.join("outside/codex.exe");
        let install = |dir: &Path| -> std::io::Result<PathBuf> {
            fs::create_dir_all(dir)?;
            let file = dir.join("codex.exe");
            fs::copy(&image, &file)?;
            Ok(file)
        };
        let project = tmp.join("project");
        let untrusted = install(&project)?;
        let npm = tmp.join("roaming/npm");
        let scope = npm.join("node_modules/@openai");
        let package = scope.join("codex");
        fs::create_dir_all(&package)?;
        fs::rename(tmp.join("linked"), package.join("linked"))?;
        let server = LocalHistoryServer::desktop(&tmp.join("store"))?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        client.command(&Command::AddWorkspace {
            root_path: project.to_string_lossy().into_owned(),
        })?;
        for path in [untrusted, package.join("linked/codex.exe")] {
            assert!(path.is_file());
            assert!(client.command(&save(&path, Kind::Codex, None)).is_err());
        }
        for script in ["codex.cmd", "codex.bat", "codex.exe"] {
            let path = npm.join(script);
            fs::write(&path, "@echo fixture 9.9.9")?;
            assert!(client.command(&save(&path, Kind::Codex, None)).is_err());
        }
        for interpreter in ["cmd.exe", "node.exe", "powershell.exe"] {
            let path = npm.join(interpreter);
            fs::copy(&image, &path)?;
            assert!(client.command(&save(&path, Kind::Custom, None)).is_err());
        }
        let link = package.join("codex.exe");
        match std::os::windows::fs::symlink_file(&image, &link) {
            Ok(()) => assert!(client.command(&save(&link, Kind::Codex, None)).is_err()),
            Err(e) if e.raw_os_error() == Some(1314) => {} // Missing symlink privilege.
            Err(e) => return Err(e.into()),
        }
        let (arch, platform, other) = match env::consts::ARCH {
            "aarch64" => ("aarch64", "win32-arm64", "win32-x64"),
            "x86" => ("i686", "win32-ia32", "win32-arm64"),
            _ => ("x86_64", "win32-x64", "win32-arm64"),
        };
        install(&scope.join(format!("codex-{other}/bin")))?;
        install(&package.join("a/b/c/d/e"))?; // Six levels below the scope.
        let nested = package.join(format!("node_modules/@openai/codex-{platform}"));
        let target = format!("vendor/{arch}-pc-windows-msvc");
        let native = nested.join(&target).join("bin");
        // A fixed lookup must still reject junctions and other architectures.
        fs::create_dir_all(nested.join(&target))?;
        fs::rename(package.join("linked"), &native)?;
        assert!(native.join("codex.exe").is_file());
        install(&package.join(format!("node_modules/@openai/codex-{other}/{target}/bin")))?;
        check_codex(&mut client, None)?;
        fs::rename(&native, package.join("linked"))?;
        fs::remove_file(npm.join("codex.exe"))?;

        // The native platform package wins over an unqualified fallback.
        let fallback = install(&package.join("bin"))?;
        let vendor = format!("{target}/codex");
        for dir in [
            package.join(&vendor),
            scope.join(format!("codex-{platform}")).join(&vendor),
            nested.join("bin"),
            nested.join(&vendor),
            native.clone(),
        ] {
            let exe = install(&dir)?;
            check_codex(&mut client, Some((&exe, "1.2.3")))?;
            fs::remove_file(exe)?;
        }
        // An inaccessible platform directory must not hide the fallback.
        let locked = install(&native)?;
        let guard = fs::File::options()
            .read(true)
            .share_mode(0)
            .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS)
            .open(&native)?;
        check_codex(&mut client, Some((&fallback, "1.2.3")))?;
        drop(guard);
        fs::remove_file(locked)?;
        for invalid in ["1.2.3-alpha.x", "1.2.3-alpha.1.extra", "1.2.3-other.1"] {
            assert!(
                client
                    .command(&save(&fallback, Kind::Codex, Some(invalid.into())))
                    .is_err()
            );
        }
        for bin in [
            "roaming/npm",
            "local/Programs/codex",
            "home/.local/bin",
            "home/.cargo/bin",
            "home/scoop/shims",
            "home/scoop/apps/codex/current",
        ] {
            let direct = install(&tmp.join(bin))?;
            check_codex(&mut client, Some((&direct, "1.2.3")))?;
            fs::remove_file(direct)?;
        }
        fs::remove_file(fallback)?;

        for (scope, package, stem) in [
            ("@anthropic-ai", "claude-code", "claude"),
            ("@google", "gemini-cli", "gemini"),
        ] {
            let bin = npm
                .join("node_modules")
                .join(scope)
                .join(package)
                .join("bin");
            fs::create_dir_all(&bin)?;
            fs::copy(&image, bin.join(format!("{stem}.exe")))?;
        }
        let Reply::DetectedCliEngines { engines } = client.command(&Command::ProbeCliEngines {})?
        else {
            panic!("probe")
        };
        for name in ["Claude Code", "Gemini CLI"] {
            assert!(engines.iter().any(|e| e.name == name
                && e.available
                && e.version_hint.as_deref() == Some("1.2.3")));
        }

        // Four hits used to give Codex just 750 ms. Simulate a cold launch
        // while the last provider stalls for 45 seconds on --version.
        let slow = native.join("codex.exe");
        fs::copy(tmp.join("slow.exe"), &slow)?;
        let stalled = npm.join("antigravity.exe");
        fs::copy(&image, &stalled)?;
        check_codex(&mut client, Some((&slow, "1.2.3-alpha.4")))?;
        fs::remove_file(slow)?;
        fs::remove_file(stalled)?;

        // Even the first child's bin is beyond the shared directory budget
        // when the breadth-first scan has 256 siblings to visit.
        let wide = package.join("wide");
        fs::create_dir(&wide)?;
        for i in 0..256 {
            fs::create_dir(wide.join(i.to_string()))?;
        }
        install(&wide.join("0/bin"))?;
        check_codex(&mut client, None)?;
        drop(client);
        server.shutdown()?;
        fs::write(tmp.join("tested"), "")?;
        Ok(())
    }
}

#[test]
fn subscription_engines() -> Test {
    // Isolate PATH in a separate test process. Never probe the host PATH.
    if env::var_os("FLINT_ENGINE_FIXTURE").is_none() {
        let tmp = tempfile::tempdir()?;
        let bin = tmp.path().join("bin");
        fs::create_dir(&bin)?;
        let file = |name: &str| bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        ENGINE_FIXTURE.install(&file("codex"))?;
        for stem in ["claude", "gemini", "plain"] {
            fs::copy(file("codex"), file(stem))?;
        }
        // Inherit both output pipes, block on stdin, and hold a file lock.
        // Neither an early leader exit nor a timeout may strand a descendant.
        for mode in ["exit-early", "stall"] {
            let dir = tmp.path().join(mode);
            fs::create_dir(&dir)?;
            let mut command = Process::new(file("plain"));
            command.arg(mode).current_dir(&dir).env_clear();
            let start = Instant::now();
            let result = flint_cli_host::stream(
                command,
                if mode == "stall" { &[0; 65536] } else { &[] },
                start + Duration::from_secs(3),
                || false,
                |_, _| Ok(()),
            );
            if mode == "exit-early" {
                assert_eq!(result?.code(), Some(2));
            } else {
                assert_eq!(
                    result.expect_err("blocked CLI must time out").kind(),
                    std::io::ErrorKind::TimedOut
                );
            }
            assert!(start.elapsed() < Duration::from_secs(6));
            assert!(dir.join("ready").exists());
            fs::File::open(dir.join("child"))?.try_lock()?;
        }
        return isolated_probe(tmp.path(), &bin);
    }
    let tmp = std::path::PathBuf::from(env::var_os("FLINT_ENGINE_FIXTURE").ok_or("fixture")?);
    let store = tmp.join("store");
    let bin = tmp.join("bin");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::DetectedCliEngines { engines } = client.command(&Command::ProbeCliEngines {})?
    else {
        panic!("probe")
    };
    assert_eq!(
        engines
            .iter()
            .filter(|e| e.available && e.version_hint.as_deref() == Some("1.2.3"))
            .count(),
        3
    );
    assert!(
        !engines
            .iter()
            .find(|e| e.name == "Antigravity")
            .ok_or("missing status")?
            .available
    );
    let executable = |name: &str| bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
    fs::copy(executable("plain"), executable("antigravity"))?;
    let before = Instant::now();
    let Reply::DetectedCliEngines { engines } = client.command(&Command::ProbeCliEngines {})?
    else {
        panic!("probe")
    };
    assert!(before.elapsed() < Duration::from_secs(5));
    assert!(
        engines
            .iter()
            .any(|e| e.name == "Antigravity" && e.available && e.version_hint.is_none())
    );
    client.command(&Command::Create { workspace_id: None })?;
    let mut cursor = SessionCursor {
        session_id: "chat-1".into(),
        after: None,
    };
    for (id, kind) in [
        ("plain", Kind::Custom),
        ("codex", Kind::Codex),
        ("claude", Kind::ClaudeCode),
        ("gemini", Kind::Antigravity),
    ] {
        let profile = CliEngineProfile {
            id: id.into(),
            name: id.into(),
            kind,
            program: bin
                .join(format!("{id}{}", env::consts::EXE_SUFFIX))
                .to_string_lossy()
                .into_owned(),
            args: if kind == Kind::Custom {
                vec!["--plain".into()]
            } else {
                vec![]
            },
            detected_version: None,
            verified_digest_short: None,
            enabled: true,
        };
        client.command(&Command::SaveCliEngineProfile {
            profile: profile.clone(),
        })?;
        client.command(&select(id))?;
        client.command(&Command::SaveCliEngineProfile { profile })?;
        start(&mut client, &mut cursor, id, "检查")?;
        let mut answer = String::new();
        let mut thinking = String::new();
        let mut calls = Vec::new();
        let mut usage = false;
        workflow(&mut client, &mut cursor, |event| {
            match event {
                Payload::TextDelta { text } => answer.push_str(&text),
                Payload::ThinkingDelta { text } => thinking.push_str(&text),
                Payload::ToolStarted { call_id, .. } if call_id.starts_with("cli-step-") => {
                    calls.push(call_id)
                }
                Payload::ToolCompleted {
                    call_id,
                    success: true,
                    ..
                } if call_id.starts_with("cli-step-") => calls.push(call_id),
                Payload::UsageUpdated { usage: row } => {
                    usage = row.input_tokens == Some(8)
                        && row.output_tokens == Some(3)
                        && row.cost.is_none()
                }
                Payload::TaskStateChanged {
                    state: TaskState::Completed,
                } => return true,
                _ => (),
            }
            false
        })?;
        assert_eq!(answer, "完成");
        if kind != Kind::Custom {
            assert_eq!(thinking, "思考");
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0], calls[1]);
            assert!(usage);
        }
    }
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let sessions = Command::Sessions {
        before: None,
        archived: None,
    };
    let Reply::Sessions {
        sessions: rows,
        settings,
        ..
    } = client.command(&sessions)?
    else {
        panic!("sessions")
    };
    assert_eq!(rows[0].cli_engine_id.as_deref(), Some("gemini"));
    assert_eq!(settings.cli_engines.len(), 4);
    assert!(settings.cli_engines.iter().all(|p| {
        p.verified_digest_short
            .as_ref()
            .is_some_and(|s| s.len() == 12)
    }));
    start(&mut client, &mut cursor, "split", "split")?;
    let mut redacted = String::new();
    let mut thinking = String::new();
    workflow(&mut client, &mut cursor, |event| {
        if let Payload::TextDelta { text } = &event {
            redacted.push_str(text);
        }
        if let Payload::ThinkingDelta { text } = &event {
            thinking.push_str(text);
        }
        completed(event)
    })?;
    assert_eq!(redacted, "[redacted sensitive output]");
    assert_eq!(thinking, redacted);
    start(&mut client, &mut cursor, "error", "error")?;
    let mut errors = Vec::new();
    let mut interrupted = Vec::new();
    workflow(&mut client, &mut cursor, |event| {
        match &event {
            Payload::Error { code, .. } => errors.push(code.clone()),
            Payload::ToolStarted { call_id, .. }
            | Payload::ToolCompleted {
                call_id,
                success: false,
                ..
            } if call_id.starts_with("cli-step-") => interrupted.push(call_id.clone()),
            _ => (),
        }
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert_eq!(errors, ["cli_ask_failed"]);
    assert_eq!(interrupted.len(), 2);
    assert_eq!(interrupted[0], interrupted[1]);
    start(&mut client, &mut cursor, "cancel", "cancel")?;
    workflow(
        &mut client,
        &mut cursor,
        |e| matches!(e,Payload::TextDelta{text} if text=="live\n"),
    )?;
    let file = fs::File::open(bin.join("child"))?;
    assert!(file.try_lock().is_err());
    let before = Instant::now();
    client.command(&Command::Cancel {
        session_id: "chat-1".into(),
        task_id: "cancel".into(),
    })?;
    workflow(&mut client, &mut cursor, |event| {
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Cancelled
            }
        )
    })?;
    assert!(before.elapsed() < Duration::from_secs(6));
    file.try_lock()?;
    client.command(&Command::SetRouting {
        routing: RoleRouting {
            planner_cli: Some("gemini".into()),
            ..Default::default()
        },
    })?;
    client.command(&Command::SelectPlanner {
        session_id: cursor.session_id.clone(),
        enabled: true,
    })?;
    for turn in ["final-only", "bad-frame"] {
        client.command(&orchestrate(&cursor.session_id, turn, turn))?;
        let reply = pending_approval(&mut client, &mut cursor, turn, turn)?;
        client.command(&reply)?;
        let mut text = String::new();
        let mut errors = Vec::new();
        workflow(&mut client, &mut cursor, |event| {
            match event {
                Payload::TextDelta { text: part } => text.push_str(&part),
                Payload::Error { code, .. } => errors.push(code),
                Payload::TaskStateChanged {
                    state: TaskState::Completed,
                } => return turn == "final-only",
                Payload::TaskStateChanged {
                    state: TaskState::Failed,
                } => return turn == "bad-frame",
                _ => (),
            }
            false
        })?;
        if turn == "final-only" {
            assert_eq!(text, "final reply");
            assert!(errors.is_empty());
        } else {
            assert!(text.is_empty());
            assert_eq!(errors, ["cli_engine_failed"]);
        }
    }
    client.command(&select("gemini"))?;
    let reply = request_approval(&mut client, &mut cursor, "disabled", "检查")?;
    let mut profile = settings
        .cli_engines
        .into_iter()
        .find(|p| p.id == "gemini")
        .ok_or("gemini")?;
    profile.enabled = false;
    client.command(&Command::SaveCliEngineProfile {
        profile: profile.clone(),
    })?;
    client.command(&reply)?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::TextDelta { .. } | Payload::ApprovalResolved { approved: true, .. }
        ));
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    assert!(client.command(&select("gemini")).is_err());
    profile.enabled = true;
    client.command(&Command::SaveCliEngineProfile { profile })?;
    client.command(&select("gemini"))?;
    // Change the registered bytes while preserving the executable name.
    fs::OpenOptions::new()
        .append(true)
        .open(executable("gemini"))?
        .write_all(b"changed")?;
    client.command(&Command::SendCli {
        session_id: cursor.session_id.clone(),
        turn_id: "changed".into(),
        prompt: "检查".into(),
    })?;
    workflow(&mut client, &mut cursor, |event| {
        assert!(!matches!(
            event,
            Payload::TextDelta { .. } | Payload::ApprovalRequested { .. }
        ));
        matches!(
            event,
            Payload::TaskStateChanged {
                state: TaskState::Failed
            }
        )
    })?;
    client.command(&Command::RemoveCliEngineProfile {
        id: "gemini".into(),
    })?;
    assert!(client.command(&select("gemini")).is_err());
    let Reply::Sessions { sessions: rows, .. } = client.command(&sessions)? else {
        panic!("sessions")
    };
    assert!(rows[0].cli.is_none() && rows[0].cli_engine_id.is_none());
    drop(client);
    server.shutdown()?;
    fs::write(tmp.join("tested"), [])?;
    Ok(())
}
