//! Run the installed CLI path with an isolated user store and no daemon.
use flint_daemon::plugins::{instructions, lock_writes};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = fs::canonicalize(temp.path())?;
        let home = root.join("home");
        let project = root.join("project");
        fs::create_dir(&home)?;
        fs::create_dir(&project)?;
        Ok(Self {
            _temp: temp,
            home,
            project,
        })
    }

    fn store(&self) -> PathBuf {
        self.home
            .join(if cfg!(windows) { "Flint" } else { ".flint" })
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_flint"));
        cmd.env("LOCALAPPDATA", &self.home)
            .env("HOME", &self.home)
            .current_dir(&self.project)
            .arg("plugins")
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str], code: i32) -> String {
        let output = self.command(args).output().expect("run flint plugins");
        let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
        let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?} {stdout} {stderr}"
        );
        if code == 0 {
            assert!(stderr.is_empty(), "{stderr}");
            stdout
        } else {
            assert!(stdout.is_empty() && !stderr.is_empty(), "{args:?} {stdout}");
            stderr
        }
    }

    fn json(&self, args: &[&str]) -> Value {
        let text = self.run(&[args, &["--json"]].concat(), 0);
        assert_eq!(text.lines().count(), 1);
        serde_json::from_str(&text).expect("one JSON document")
    }
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).expect("fixture file")).expect("valid JSON")
}

#[test]
fn scaffold_is_discoverable_safe_and_selectively_replaceable() -> Result {
    let f = Fixture::new()?;
    assert_eq!(f.json(&["list"]), json!({"plugins": [], "diagnostics": []}));
    assert!(f.run(&["list"], 0).contains("flint plugins init"));
    let args = ["init", "demo-1"];
    let message = f.run(&args, 0);
    assert!(message.contains("BLAKE3") && message.contains(".flint/plugins/demo-1/hooks.json"));
    assert!(message.contains("flint plugins list"));
    let dir = f.project.join(".flint/plugins/demo-1");
    let manifest = dir.join("plugin.json");
    assert_eq!(read(&manifest)["name"], "demo-1");
    let hooks = read(&dir.join("hooks.json"));
    assert_eq!(hooks["hooks"]["PreToolUse"][0]["enabled"], false);
    assert!(hooks["_comment"].as_str().is_some_and(
        |s| s.contains("trustedFiles") && s.contains(".flint/plugins/demo-1/hooks.json")
    ));
    for file in ["rules/style.md", "skills/sample/SKILL.md"] {
        assert!(message.contains(file));
        let sample = fs::read_to_string(dir.join(file))?;
        assert!(!sample.trim().is_empty());
        let edited = format!("Custom instructions for {file}");
        fs::write(dir.join(file), &edited)?;
        assert!(
            instructions(&f.store(), &f.project)?
                .iter()
                .any(|e| { e.key.ends_with(file) && e.content.ends_with(edited.as_bytes()) })
        );
    }
    assert_eq!(instructions(&f.store(), &f.project)?.len(), 2);
    fs::write(dir.join("mcp_config.json"), "{}")?;
    assert_eq!(
        f.json(&["list"])["plugins"],
        json!([{
            "id":"demo-1", "scope":"workspace", "enabled":true, "enabled_override":null,
            "shadows_global":false, "hooks":1, "skills":1, "rules":1, "mcp":1
        }])
    );
    assert!(f.run(&["disable", "demo-1"], 0).contains("override"));
    assert!(instructions(&f.store(), &f.project)?.is_empty());
    fs::write(&manifest, "broken")?;
    assert!(f.run(&args, 1).contains("--force"));
    assert_eq!(fs::read_to_string(&manifest)?, "broken");
    f.run(&["init", "demo-1", "--force"], 0);
    assert_eq!(read(&manifest)["name"], "demo-1");
    assert_eq!(fs::read_to_string(dir.join("mcp_config.json"))?, "{}");
    assert_eq!(f.json(&["list"])["plugins"][0]["enabled"], false);
    assert!(!f.store().join("hooks.json").exists());
    Ok(())
}

#[test]
fn workspace_wins_even_when_disabled_or_broken_and_reset_uses_its_manifest() -> Result {
    let f = Fixture::new()?;
    let local = f.project.join("other project");
    fs::create_dir(&local)?;
    f.run(&["init", "style", "--scope", "global"], 0);
    assert!(f.store().join("plugins/style/plugin.json").is_file());
    f.run(&["init", "style", "--workspace", "other project"], 0);
    let manifest = local.join(".flint/plugins/style/plugin.json");
    let original = r#"{"name":"Display label","disabled":true}"#;
    fs::write(&manifest, original)?;
    let list = ["list", "--workspace", "other project"];
    let report = f.json(&list);
    let row = &report["plugins"][0];
    assert_eq!(row["scope"], "workspace");
    assert_eq!(row["shadows_global"], true);
    assert_eq!(row["enabled"], false);
    assert!(row["enabled_override"].is_null());
    let table = f.run(&list, 0);
    for token in [
        "style",
        "workspace",
        "disabled",
        "default",
        "HOOKS",
        "SHADOWED",
        "global",
    ] {
        assert!(table.contains(token), "{table}");
    }
    let notice = f.run(
        &[
            "init",
            "style",
            "--workspace",
            "other project",
            "--scope",
            "global",
            "--force",
        ],
        0,
    );
    assert!(notice.contains("遮蔽"));
    let hook = read(&f.store().join("plugins/style/hooks.json"));
    let comment = hook["_comment"].as_str().expect("instructions");
    assert!(comment.contains("plugins/style/hooks.json") && !comment.contains(".flint/"));
    for (action, enabled, choice) in [
        ("enable", true, json!(true)),
        ("disable", false, json!(false)),
        ("reset", false, Value::Null),
    ] {
        let text = f.run(&[action, "style", "--workspace", "other project"], 0);
        assert!(
            text.contains("workspace")
                && text.contains("shadows global")
                && text.contains("跨工作区")
        );
        let changed = f.json(&[action, "style", "--workspace", "other project"]);
        assert_eq!(changed["id"], "style");
        assert_eq!(changed["enabled"], enabled);
        assert_eq!(changed["enabled_override"], choice);
        assert_eq!(f.json(&list)["plugins"][0], changed);
        let global = &f.json(&["list"])["plugins"][0];
        assert_eq!(global["scope"], "global");
        assert_eq!(global["enabled"], action != "disable");
        assert_eq!(global["enabled_override"], choice);
    }
    assert_eq!(fs::read_to_string(&manifest)?, original);
    let config = f.store().join("config.json");
    let before = fs::read(&config)?;
    assert!(read(&config)["plugins"].get("style").is_none());
    fs::write(&manifest, "{")?;
    let broken = f.json(&list);
    assert_eq!(broken["plugins"], json!([]));
    let issue = &broken["diagnostics"][0];
    assert_eq!(issue["path"], ".flint/plugins/style/plugin.json");
    assert!(
        issue["reason"]
            .as_str()
            .is_some_and(|s| s.contains("invalid JSON") && s.contains("shadowed"))
    );
    assert!(f.run(&list, 0).contains("invalid JSON"));
    f.run(&["enable", "style", "--workspace", "other project"], 4);
    for action in ["enable", "disable", "reset"] {
        let message = f.run(&[action, "missing", "--json"], 4);
        assert!(
            message.starts_with("flint: ")
                && message.contains("missing")
                && message.contains("flint plugins list")
        );
    }
    assert_eq!(fs::read(config)?, before);
    Ok(())
}

#[test]
fn concurrent_processes_keep_other_preferences_and_fail_closed_on_bad_config() -> Result {
    let f = Fixture::new()?;
    for id in ["one", "two"] {
        f.run(&["init", id], 0);
    }
    let config = f.store().join("config.json");
    fs::write(&config, r#"{"other":7,"plugins":{"one":{"custom":42}}}"#)?;
    let mut first = f
        .command(&["disable", "one"])
        .stdout(Stdio::null())
        .spawn()?;
    f.run(&["disable", "two"], 0);
    assert!(first.wait()?.success());
    assert_eq!(
        read(&config),
        json!({
            "other":7, "plugins":{"one":{"custom":42,"enabled":false},"two":{"enabled":false}}
        })
    );
    let lock = lock_writes(&f.store())?;
    let mut first = f.command(&["reset", "one"]).stdout(Stdio::null()).spawn()?;
    let mut second = f
        .command(&["enable", "two"])
        .stdout(Stdio::null())
        .spawn()?;
    drop(lock);
    assert!(first.wait()?.success());
    assert!(second.wait()?.success());
    assert_eq!(
        read(&config),
        json!({
            "other":7, "plugins":{"one":{"custom":42},"two":{"enabled":true}}
        })
    );
    fs::write(&config, "broken")?;
    assert!(f.run(&["enable", "one"], 1).contains("config.json"));
    assert_eq!(fs::read_to_string(config)?, "broken");
    Ok(())
}

#[test]
fn rejects_traversal_device_names_invalid_workspaces_and_store_overlap() -> Result {
    let f = Fixture::new()?;
    let help = f.run(&["--help"], 0);
    assert!(help.contains("flint plugins init"));
    assert_eq!(f.run(&["init", "-h"], 0), help);
    for name in [
        "",
        ".",
        "..",
        "../escape",
        r"..\escape",
        "bad/name",
        "x:y",
        "two words",
        "x\n",
        "x\u{1b}",
        "con",
        "NUL",
        "Lpt1",
        "-x",
        "--force",
        &"x".repeat(65),
    ] {
        f.run(&["init", name, "--force"], 2);
    }
    assert!(!f.project.join(".flint").exists());
    assert!(!f.store().exists());
    for path in ["  ", "dir\tname"] {
        f.run(&["list", "--workspace", path], 2);
    }
    f.run(&["init", "demo", "--workspace", "absent"], 4);
    f.run(&["list"], 0);
    f.run(
        &[
            "init",
            "demo",
            "--workspace",
            f.store().to_str().expect("store"),
        ],
        1,
    );
    assert!(!f.store().join(".flint").exists());
    Ok(())
}

#[test]
fn init_does_not_push_the_collection_past_the_inventory_limit() -> Result {
    let f = Fixture::new()?;
    f.run(&["init", "first"], 0);
    let dir = f.project.join(".flint/plugins");
    for index in 1..128 {
        fs::write(dir.join(format!(".entry-{index}")), "")?;
    }
    assert!(f.run(&["init", "extra", "--force"], 1).contains("128"));
    assert!(!dir.join("extra").exists());
    f.run(&["init", "first", "--force"], 0);
    assert_eq!(f.json(&["list"])["plugins"][0]["id"], "first");
    Ok(())
}

#[test]
fn concurrent_inits_share_the_last_available_slot() -> Result {
    let f = Fixture::new()?;
    f.run(&["init", "first"], 0);
    let dir = f.project.join(".flint/plugins");
    for index in 1..127 {
        fs::write(dir.join(format!(".entry-{index}")), "")?;
    }
    let lock = lock_writes(&f.store())?;
    let start = |name: &str| {
        f.command(&["init", name, "--force"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
    };
    let first = start("a")?;
    let second = start("b")?;
    drop(lock);
    let mut results = [first.wait_with_output()?, second.wait_with_output()?];
    results.sort_by_key(|r| r.status.code());
    assert!(results[0].status.success());
    assert_eq!(results[1].status.code(), Some(1));
    assert!(String::from_utf8_lossy(&results[1].stderr).contains("128"));
    assert_eq!(fs::read_dir(dir)?.count(), 128);
    assert_eq!(
        f.json(&["list"])["plugins"].as_array().expect("rows").len(),
        2
    );
    Ok(())
}

#[test]
fn force_checks_rule_and_skill_capacity_before_overwriting_files() -> Result {
    let f = Fixture::new()?;
    for (name, kind, leaf) in [("one", "rules", "style.md"), ("two", "skills", "sample")] {
        let bundle = f.project.join(".flint/plugins").join(name);
        let dir = bundle.join(kind);
        fs::create_dir_all(&dir)?;
        fs::write(bundle.join("plugin.json"), "{}")?;
        for index in 0..128 {
            fs::write(dir.join(format!(".entry-{index}")), "")?;
        }
        let args = ["init", name, "--force"];
        assert!(f.run(&args, 1).contains("128"));
        assert_eq!(fs::read_to_string(bundle.join("plugin.json"))?, "{}");
        assert!(!dir.join(leaf).exists());
        assert_eq!(fs::read_dir(&bundle)?.count(), 2, "no partial scaffold");
        fs::remove_file(dir.join(".entry-0"))?;
        f.run(&args, 0);
        f.run(&args, 0);
        assert_eq!(fs::read_dir(dir)?.count(), 128);
    }
    Ok(())
}

#[test]
fn force_rejects_invalid_template_targets_before_creating_subdirectories() -> Result {
    let f = Fixture::new()?;
    let bundle = f.project.join(".flint/plugins/demo");
    fs::create_dir_all(bundle.join("hooks.json"))?;
    fs::write(bundle.join("plugin.json"), "{}")?;
    f.run(&["init", "demo", "--force"], 1);
    assert_eq!(fs::read_to_string(bundle.join("plugin.json"))?, "{}");
    assert_eq!(fs::read_dir(&bundle)?.count(), 2);
    Ok(())
}

#[cfg(windows)]
#[test]
fn init_refuses_a_junction_in_the_workspace_plugin_path() -> Result {
    let f = Fixture::new()?;
    fs::create_dir(f.project.join(".flint"))?;
    let result = Command::new("cmd.exe")
        .current_dir(f.project.join(".flint"))
        .args(["/D", "/C", "mklink", "/J", "plugins", r"..\..\home"])
        .output()?;
    assert!(result.status.success());
    for args in [&["init", "demo"][..], &["init", "demo", "--force"]] {
        f.run(args, 1);
        assert!(!f.home.join("demo").exists());
    }
    Ok(())
}

#[test]
fn force_refuses_linked_directories_and_files_before_replacing_templates() -> Result {
    #[cfg(unix)]
    use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
    #[cfg(windows)]
    use std::os::windows::fs::{symlink_dir as link_dir, symlink_file as link_file};
    let f = Fixture::new()?;
    let outside = f.home.join("outside");
    fs::create_dir(&outside)?;
    let alias = f.project.join("alias");
    let linked = link_dir(&outside, &alias);
    #[cfg(windows)]
    if linked
        .as_ref()
        .is_err_and(|e| e.raw_os_error() == Some(1314))
    {
        return Ok(());
    }
    linked?;
    f.run(&["init", "demo", "--workspace", "alias", "--force"], 1);
    let bundle = f.project.join(".flint/plugins/demo");
    fs::create_dir_all(bundle.join("rules"))?;
    link_dir(&outside, bundle.join("skills"))?;
    let args = ["init", "demo", "--force"];
    f.run(&args, 1);
    assert_eq!(fs::read_dir(&outside)?.count(), 0);
    let bundle = f.project.join(".flint/plugins/another");
    fs::create_dir_all(bundle.join("rules"))?;
    let target = outside.join("original");
    fs::write(&target, "keep")?;
    link_file(&target, bundle.join("plugin.json"))?;
    fs::write(bundle.join("rules/style.md"), "custom")?;
    f.run(&["init", "another", "--force"], 1);
    assert_eq!(fs::read_to_string(target)?, "keep");
    assert_eq!(fs::read_to_string(bundle.join("rules/style.md"))?, "custom");
    Ok(())
}
