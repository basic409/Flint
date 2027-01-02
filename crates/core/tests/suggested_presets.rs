use flint_core::StopHook;
use std::{fs, io, path::Path};

#[test]
fn root_only_suggestions_are_inert_and_explain_their_markers() -> io::Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    fs::create_dir(root.join("nested"))?;
    fs::write(root.join("nested/Cargo.toml"), [])?;
    fs::create_dir(root.join("package.json"))?;
    fs::write(root.join("tsconfig.json"), [])?;
    fs::write(root.join("yarn.lock"), [])?;
    assert!(StopHook::suggest_presets(root)?.is_empty());

    fs::remove_dir(root.join("package.json"))?;
    for file in [
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "pytest.ini",
        "pubspec.yaml",
        "go.mod",
    ] {
        // A marker need not be valid UTF-8, let alone a valid manifest.
        fs::write(root.join(file), [0xff, 0])?;
    }
    let suggestions = StopHook::suggest_presets(root)?;
    assert_eq!(suggestions, StopHook::suggest_presets(root)?);
    let expected = [
        ("cargo", &["check"][..], &["Cargo.toml"][..]),
        ("cargo", &["test"], &["Cargo.toml"]),
        ("yarn", &["test"], &["package.json", "yarn.lock"]),
        (
            "yarn",
            &["run", "tsc", "--noEmit"],
            &["package.json", "yarn.lock", "tsconfig.json"],
        ),
        ("pytest", &[], &["pyproject.toml", "pytest.ini"]),
        ("flutter", &["analyze"], &["pubspec.yaml"]),
        ("flutter", &["test"], &["pubspec.yaml"]),
        ("go", &["test", "./..."], &["go.mod"]),
    ];
    assert_eq!(suggestions.len(), expected.len());
    for (preset, (program, args, files)) in suggestions.iter().zip(expected) {
        assert!(!preset.enabled);
        assert!(!preset.name.is_empty() && !preset.description.is_empty());
        assert_eq!((preset.program, preset.args), (program, args));
        assert_eq!(preset.trigger_files, files);
    }
    fs::remove_file(root.join("pyproject.toml"))?;
    assert_eq!(
        StopHook::suggest_presets(root)?[4].trigger_files,
        ["pytest.ini"]
    );
    Ok(())
}

#[test]
fn package_manager_and_type_check_depend_only_on_regular_root_files() -> io::Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let manifest =
        r#"{"scripts":{"test":"echo unexpected > executed","typecheck":"custom && run"}}"#;
    fs::write(root.join("package.json"), manifest)?;
    let npm = StopHook::suggest_presets(root)?;
    assert_eq!(npm.len(), 1);
    assert_eq!(npm[0].program, "npm");
    assert_eq!(npm[0].args, ["test"]);
    assert_eq!(npm[0].trigger_files, ["package.json"]);

    fs::write(root.join("tsconfig.json"), [])?;
    // Accumulate locks to exercise the deterministic pnpm > Yarn > npm order.
    for (lock, program, args) in [
        (
            None,
            "npm",
            &["exec", "--offline", "--no", "--", "tsc", "--noEmit"][..],
        ),
        (Some("yarn.lock"), "yarn", &["run", "tsc", "--noEmit"]),
        (Some("pnpm-lock.yaml"), "pnpm", &["exec", "tsc", "--noEmit"]),
    ] {
        let mut files = vec!["package.json"];
        if let Some(lock) = lock {
            fs::write(root.join(lock), [])?;
            files.push(lock);
        }
        let checks = StopHook::suggest_presets(root)?;
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().all(|p| p.program == program && !p.enabled));
        assert_eq!(checks[0].args, ["test"]);
        assert_eq!(checks[0].trigger_files, files);
        files.push("tsconfig.json");
        assert_eq!(checks[1].args, args);
        assert_eq!(checks[1].trigger_files, files);
    }
    assert_eq!(fs::read_to_string(root.join("package.json"))?, manifest);
    assert!(!root.join("executed").exists());
    Ok(())
}

#[test]
fn rejects_parent_components_before_normalization_and_non_directory_roots() -> io::Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    fs::create_dir(root.join("sub"))?;
    fs::write(root.join("go.mod"), [])?;
    assert!(StopHook::suggest_presets(&root.join("sub/..")).is_err());
    assert!(StopHook::suggest_presets(&root.join("go.mod")).is_err());
    assert!(StopHook::suggest_presets(Path::new("")).is_err());
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn ignores_redirected_markers_and_rejects_redirected_ancestors() -> io::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir as link_dir, symlink_file as link_file};

    let workspace = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let root = workspace.path();
    fs::create_dir(outside.path().join("sub"))?;
    let target = outside.path().join("sub/go.mod");
    fs::write(&target, [])?;
    for name in [
        "Cargo.toml",
        "package.json",
        "tsconfig.json",
        "pnpm-lock.yaml",
    ] {
        link_file(&target, root.join(name))?;
    }
    link_dir(outside.path(), root.join("link"))?;
    assert!(StopHook::suggest_presets(root)?.is_empty());
    assert!(StopHook::suggest_presets(&root.join("link")).is_err());
    assert!(StopHook::suggest_presets(&root.join("link/sub")).is_err());
    fs::remove_file(root.join("package.json"))?;
    fs::write(root.join("package.json"), [])?;
    let checks = StopHook::suggest_presets(root)?;
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].program, "npm");
    assert_eq!(checks[0].trigger_files, ["package.json"]);
    Ok(())
}
