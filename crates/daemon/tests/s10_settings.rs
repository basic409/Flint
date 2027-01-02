use flint_core::PriceBook;
use flint_daemon::{LocalHistoryClient, LocalHistoryServer};
use flint_protocol::{DesktopCommand as Command, DesktopReply as Reply};
use std::{fs, path::Path};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn register(client: &mut LocalHistoryClient, path: &Path) -> Test<u32> {
    let Reply::WorkspaceAdded { workspace } = client.command(&Command::AddWorkspace {
        root_path: path.to_str().ok_or("invalid test root")?.into(),
    })?
    else {
        return Err("expected workspace".into());
    };
    Ok(workspace.workspace_id)
}

#[test]
fn catalog_preserves_all_quotes_and_unknown_cache_rates() -> Test {
    let tmp = tempfile::tempdir()?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let Reply::PriceCatalog { entries } = client.command(&Command::GetPriceCatalog {})? else {
        return Err("expected price catalog".into());
    };
    let catalog = PriceBook::catalog();
    assert_eq!(entries.len(), catalog.len());
    for (entry, source) in entries.iter().zip(catalog) {
        assert_eq!(entry.provider, source.provider);
        assert_eq!(entry.model_id, source.model);
        assert_eq!(entry.catalog_version, PriceBook::catalog_version());
        assert_eq!(entry.input_price, source.prices.input_price);
        assert_eq!(entry.output_price, source.prices.output_price);
        assert_eq!(entry.cache_read_price, source.prices.cache_read_price);
        assert_eq!(entry.cache_write_price, source.prices.cache_write_price);
    }
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn detection_only_reads_metadata_and_keeps_subprojects_separate() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    fs::create_dir_all(root.join("apps/desktop/deeper"))?;
    fs::write(root.join("apps/desktop/deeper/Cargo.toml"), [])?;
    let store = tmp.path().join("store");
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let workspace_id = register(&mut client, &root)?;
    let detect = Command::DetectStopHookPresets { workspace_id };
    assert!(
        matches!(client.command(&detect)?, Reply::StopHookPresets { presets } if presets.is_empty())
    );
    for file in [
        "Cargo.toml",
        "package.json",
        "pubspec.yaml",
        "go.mod",
        "pyproject.toml",
        "pytest.ini",
        "apps/Cargo.toml",
        "apps/desktop/pubspec.yaml",
    ] {
        // Invalid manifest data must not influence any command or argument.
        fs::write(root.join(file), [0xff, 0])?;
    }
    let Reply::StopHookPresets { presets } = client.command(&detect)? else {
        return Err("expected presets".into());
    };
    let expected = [
        ("flutter-test", "flutter", "flutter", "test", 180, "."),
        ("go-test", "go", "go", "test ./...", 120, "."),
        ("node-test", "node", "npm", "test", 120, "."),
        ("python-test", "python", "pytest", "", 120, "."),
        ("rust-test", "rust", "cargo", "test", 300, "."),
        ("rust-test@apps", "rust", "cargo", "test", 300, "apps"),
        (
            "flutter-test@apps/desktop",
            "flutter",
            "flutter",
            "test",
            180,
            "apps/desktop",
        ),
    ];
    assert_eq!(presets.len(), expected.len());
    for (item, (id, stack, program, args, seconds, cwd)) in presets.iter().zip(expected) {
        assert_eq!(item.id, id);
        assert_eq!(item.stack, stack);
        assert_eq!(item.program, program);
        assert_eq!(item.args.join(" "), args);
        assert_eq!(item.timeout_secs, seconds);
        assert_eq!(item.relative_workdir, cwd);
        assert!(!item.label_zh.is_empty() && !item.label_en.is_empty());
        assert!(!item.description_zh.is_empty() && !item.description_en.is_empty());
    }
    assert!(matches!(
        client.command(&Command::GetStopHook { workspace_id })?,
        Reply::StopHook {
            preset: None,
            verifier_registered: false
        }
    ));
    assert!(
        client
            .command(&Command::DetectStopHookPresets { workspace_id: 0 })
            .is_err()
    );
    let private = register(&mut client, &store)?;
    assert!(
        client
            .command(&Command::DetectStopHookPresets {
                workspace_id: private
            })
            .is_err()
    );
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[test]
fn only_explicit_save_persists_a_current_workspace_preset() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("project");
    let store = tmp.path().join("store");
    fs::create_dir_all(root.join("service"))?;
    let marker = root.join("service/go.mod");
    fs::write(&marker, [])?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let workspace_id = register(&mut client, &root)?;
    let save = |id: &str, timeout_secs| Command::SaveStopHook {
        workspace_id,
        preset_id: id.into(),
        timeout_secs,
    };
    let get = Command::GetStopHook { workspace_id };
    let id = "go-test@service";
    assert!(client.command(&save("go-test@../service", 60)).is_err());
    assert!(client.command(&save(id, 0)).is_err());
    assert!(client.command(&save(id, 3601)).is_err());
    assert!(matches!(
        client.command(&get)?,
        Reply::StopHook { preset: None, .. }
    ));
    for seconds in [1, 3600] {
        assert!(matches!(
            client.command(&save(id, seconds))?,
            Reply::StopHook { preset: Some(item), .. } if item.timeout_secs == seconds
        ));
    }
    let Reply::StopHook {
        preset: Some(saved),
        verifier_registered: false,
    } = client.command(&save(id, 90))?
    else {
        return Err("expected saved preset".into());
    };
    assert_eq!(saved.args, ["test", "./..."]);
    assert_eq!(saved.relative_workdir, "service");
    assert_eq!(saved.timeout_secs, 90);
    drop(client);
    server.shutdown()?;
    let server = LocalHistoryServer::desktop(&store)?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    fs::remove_file(&marker)?;
    assert!(matches!(
        client.command(&Command::DetectStopHookPresets { workspace_id })?,
        Reply::StopHookPresets { presets } if presets.is_empty()
    ));
    assert!(client.command(&save(id, 30)).is_err());
    assert!(
        matches!(client.command(&get)?, Reply::StopHook { preset: Some(item), .. } if item == saved)
    );
    client.command(&Command::ClearStopHook { workspace_id })?;
    assert!(matches!(
        client.command(&get)?,
        Reply::StopHook { preset: None, .. }
    ));
    fs::write(marker, [])?;
    client.command(&save(id, 90))?;
    client.command(&Command::RemoveWorkspace { workspace_id })?;
    let readded = register(&mut client, &root)?;
    assert!(matches!(
        client.command(&Command::GetStopHook {
            workspace_id: readded
        })?,
        Reply::StopHook { preset: None, .. }
    ));
    drop(client);
    server.shutdown()?;
    Ok(())
}

#[cfg(windows)]
#[test]
fn replaced_workspace_ancestor_blocks_detection_and_save_but_allows_clear() -> Test {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().join("parent");
    let root = parent.join("project");
    fs::create_dir_all(&root)?;
    fs::write(root.join("go.mod"), [])?;
    let server = LocalHistoryServer::desktop(&tmp.path().join("store"))?;
    let mut client = LocalHistoryClient::connect(server.endpoint())?;
    let workspace_id = register(&mut client, &root)?;
    let save = Command::SaveStopHook {
        workspace_id,
        preset_id: "go-test".into(),
        timeout_secs: 20,
    };
    client.command(&save)?;
    fs::rename(&parent, tmp.path().join("moved"))?;
    let result = std::process::Command::new("cmd.exe")
        .current_dir(tmp.path())
        .args(["/D", "/C", "mklink", "/J", "parent", "moved"])
        .output()?;
    assert!(result.status.success());
    assert!(
        client
            .command(&Command::DetectStopHookPresets { workspace_id })
            .is_err()
    );
    assert!(client.command(&save).is_err());
    assert!(matches!(
        client.command(&Command::ClearStopHook { workspace_id })?,
        Reply::StopHook { preset: None, .. }
    ));
    drop(client);
    server.shutdown()?;
    Ok(())
}
