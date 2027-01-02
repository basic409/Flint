use flint_core::{
    ModelCall,
    hooks::{Context, Decision, Event, Hooks},
    plugins::{Manifest, Scope, discover, instructions, inventory, set_enabled},
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

type Test = Result<(), Box<dyn std::error::Error>>;

// Windows without Developer Mode can still exercise the directory reparse
// point and file link-count checks. Propagate all other fixture errors.
#[cfg(windows)]
fn link_dir(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    match std::os::windows::fs::symlink_dir(target, link) {
        Err(e) if e.raw_os_error() == Some(1314) => junction(target, link),
        result => result,
    }
}

#[cfg(windows)]
fn junction(target: &Path, link: &Path) -> io::Result<()> {
    let base = target
        .ancestors()
        .find(|p| link.starts_with(p))
        .expect("fixture base");
    let output = Command::new("cmd.exe")
        .current_dir(base)
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link.strip_prefix(base).expect("fixture link"))
        .arg(target.strip_prefix(base).expect("fixture target"))
        .output()?;
    assert!(output.status.success());
    Ok(())
}

#[cfg(windows)]
fn link_file(target: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let (target, link) = (target.as_ref(), link.as_ref());
    match std::os::windows::fs::symlink_file(target, link) {
        Err(e) if e.raw_os_error() == Some(1314) => fs::hard_link(target, link),
        result => result,
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    store: PathBuf,
    root: PathBuf,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let store = base.join("store");
        let root = base.join("project");
        fs::create_dir(&store)?;
        fs::create_dir(&root)?;
        Ok(Self {
            _temp: temp,
            store,
            root,
        })
    }

    fn bundle(&self, scope: Scope, name: &str, manifest: Value) -> io::Result<PathBuf> {
        let dir = match scope {
            Scope::Workspace => self.root.join(".flint/plugins"),
            Scope::Global => self.store.join("plugins"),
        }
        .join(name);
        fs::create_dir_all(dir.join("skills/check"))?;
        fs::create_dir_all(dir.join("rules"))?;
        fs::write(dir.join("plugin.json"), manifest.to_string())?;
        fs::write(dir.join("skills/check/SKILL.md"), "Check formatting")?;
        fs::write(dir.join("rules/style.md"), "Format code")?;
        Ok(dir)
    }
}

#[test]
fn inventory_is_deterministic_and_only_markdown_enters_context() -> Test {
    let f = Fixture::new()?;
    assert!(discover(&f.store, &f.root)?.is_empty());
    let local = f.bundle(
        Scope::Workspace,
        "local",
        json!({
            "name":"Shared display name", "description":"Formatting",
            "version":"2.1", "author":"Team", "homepage":"home", "repository":"source",
            "disabled":false, "skills":["../../elsewhere"]
        }),
    )?;
    f.bundle(
        Scope::Global,
        "global",
        json!({"name":"Shared display name"}),
    )?;
    fs::write(local.join("rules/style.zh CN.md"), "Use tabs")?;
    fs::write(local.join("rules/style.txt"), "Ignore")?;
    fs::write(local.join("hooks.json"), "not a command")?;
    fs::write(
        local.join("mcp_config.json"),
        r#"{"mcpServers":{"unused":{}}}"#,
    )?;
    let plugins = discover(&f.store, &f.root)?;
    assert_eq!(plugins, discover(&f.store, &f.root)?);
    assert_eq!(plugins.len(), 2);
    assert_eq!(plugins[0].scope, Scope::Global);
    let p = &plugins[1];
    assert_eq!(p.scope, Scope::Workspace);
    assert_eq!(p.dir_name, "local");
    assert!(p.enabled && p.has_hooks && p.has_mcp_config);
    assert_eq!(
        p.manifest,
        Some(Manifest {
            name: "Shared display name".into(),
            description: Some("Formatting".into()),
            version: Some("2.1".into()),
            author: Some("Team".into()),
            homepage: Some("home".into()),
            repository: Some("source".into()),
            disabled: false,
        })
    );
    let entries = instructions(&f.store, &f.root)?;
    assert_eq!(
        entries.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
        [
            "plugins/global/rules/style.md",
            "plugins/global/skills/check/SKILL.md",
            "plugins/local/rules/style.md",
            "plugins/local/rules/style.zh CN.md",
            "plugins/local/skills/check/SKILL.md",
        ]
    );
    for entry in entries {
        let text = std::str::from_utf8(&entry.content)?;
        assert!(text.contains(&entry.key));
        assert!(!text.contains("mcpServers") && !text.contains("not a command"));
    }
    assert!(Hooks::discover(&f.store, &f.root).is_empty());
    Ok(())
}

#[test]
fn workspace_shadows_the_whole_bundle_and_choices_survive_reinstall() -> Test {
    let f = Fixture::new()?;
    let global = f.bundle(Scope::Global, "style", json!({}))?;
    fs::write(global.join("rules/only-global.md"), "Global")?;
    let manifest = json!({"name":"Style guide","disabled":true});
    let local = f.bundle(Scope::Workspace, "style", manifest.clone())?;
    let config = f.store.join("config.json");
    fs::write(
        &config,
        r#"{"extra":7,"plugins":{"style":{"custom":1},"other":{"enabled":false}}}"#,
    )?;
    // A repository has no authority over the private switch.
    fs::write(
        f.root.join(".flint/config.json"),
        r#"{"plugins":{"style":{"enabled":true}}}"#,
    )?;
    let plugins = discover(&f.store, &f.root)?;
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].scope, Scope::Workspace);
    assert_eq!(plugins[0].root, local);
    assert!(plugins[0].shadows_global);
    assert_eq!(plugins[0].enabled_override, None);
    let globals = inventory(&f.store, None)?;
    assert_eq!(globals.plugins[0].root, global);
    assert!(!globals.plugins[0].shadows_global);
    assert!(globals.diagnostics.is_empty());
    assert!(!plugins[0].enabled);
    assert_eq!(plugins[0].rules.len(), 1);
    assert!(instructions(&f.store, &f.root)?.is_empty());

    set_enabled(&f.store, "style", true)?;
    assert_eq!(
        fs::read_to_string(local.join("plugin.json"))?,
        manifest.to_string()
    );
    assert_eq!(instructions(&f.store, &f.root)?.len(), 2);
    let saved: Value = serde_json::from_slice(&fs::read(&config)?)?;
    assert_eq!(
        saved,
        json!({"extra":7,"plugins":{"style":{"custom":1,"enabled":true},"other":{"enabled":false}}})
    );
    assert_eq!(discover(&f.store, &f.root)?[0].enabled_override, Some(true));
    set_enabled(&f.store, "style", None)?;
    assert!(!discover(&f.store, &f.root)?[0].enabled);
    let restored: Value = serde_json::from_slice(&fs::read(&config)?)?;
    assert_eq!(
        restored,
        json!({"extra":7,"plugins":{"style":{"custom":1},"other":{"enabled":false}}})
    );
    set_enabled(&f.store, "style", true)?;
    fs::rename(&local, f.root.join("previous"))?;
    assert_eq!(discover(&f.store, &f.root)?[0].scope, Scope::Global);
    f.bundle(
        Scope::Workspace,
        "style",
        json!({"version":"3","disabled":true}),
    )?;
    assert!(discover(&f.store, &f.root)?[0].enabled);
    set_enabled(&f.store, "style", false)?;
    fs::write(local.join("plugin.json"), "{}")?;
    assert!(!discover(&f.store, &f.root)?[0].enabled);
    assert!(instructions(&f.store, &f.root)?.is_empty());
    Ok(())
}

#[test]
fn malformed_manifest_never_downgrades_to_legacy_or_global() -> Test {
    let f = Fixture::new()?;
    f.bundle(Scope::Global, "demo", json!({}))?;
    let dir = f.bundle(Scope::Workspace, "demo", json!({}))?;
    fs::write(dir.join("hooks.json"), "{}")?;
    for (bad, reason) in [
        ("{", "line 1"),
        ("null", "object"),
        (r#"{"disabled":1}"#, "disabled"),
        (r#"{"author":[]}"#, "author"),
        (r#"{"name":null}"#, "name"),
        (r#"{"name":""}"#, "name"),
        (r#"{"name":"  "}"#, "name"),
        (r#"{"name":".."}"#, "name"),
        (r#"{"name":"../demo"}"#, "name"),
        (r#"{"name":"/demo"}"#, "name"),
        (r#"{"name":"D:demo"}"#, "name"),
        (r#"{"name":"\\\\host\\demo"}"#, "name"),
        (r#"{"name":"demo\nother"}"#, "name"),
    ] {
        fs::write(dir.join("plugin.json"), bad)?;
        let report = inventory(&f.store, Some(&f.root))?;
        assert!(report.plugins.is_empty());
        assert_eq!(report.diagnostics.len(), 1);
        let issue = &report.diagnostics[0];
        assert_eq!(issue.path, dir.join("plugin.json"));
        assert!(issue.reason.contains(reason) && issue.reason.contains("shadowed"));
        assert!(instructions(&f.store, &f.root)?.is_empty());
    }
    fs::write(dir.join("plugin.json"), vec![b' '; 65_537])?;
    let report = inventory(&f.store, Some(&f.root))?;
    assert!(report.plugins.is_empty());
    assert!(report.diagnostics[0].reason.contains("64 KiB"));
    fs::remove_file(dir.join("plugin.json"))?;
    let plugins = discover(&f.store, &f.root)?;
    assert!(plugins[0].manifest.is_none() && plugins[0].has_hooks);
    assert!(instructions(&f.store, &f.root)?.is_empty());
    set_enabled(&f.store, "demo", false)?;
    assert!(!discover(&f.store, &f.root)?[0].enabled);
    Ok(())
}

#[test]
fn unsafe_paths_and_broken_preferences_fail_closed() -> Test {
    let f = Fixture::new()?;
    f.bundle(Scope::Workspace, "style", json!({}))?;
    for name in [
        "",
        "..",
        "../demo",
        "/demo",
        "a/b",
        r"a\b",
        "a:b",
        ".",
        r"D:\demo",
        r"\\host\demo",
        &"x".repeat(65),
    ] {
        assert!(set_enabled(&f.store, name, true).is_err());
    }
    assert!(!f.store.join("config.json").exists());
    // PathBuf::join normalizes parent segments on verbatim Windows paths.
    let with_parent = |path: &Path| {
        let mut raw = path.as_os_str().to_owned();
        raw.push(std::path::MAIN_SEPARATOR_STR);
        raw.push("..");
        raw.push(std::path::MAIN_SEPARATOR_STR);
        raw.push(path.file_name().unwrap_or_default());
        PathBuf::from(raw)
    };
    assert!(discover(&f.store, &with_parent(&f.root)).is_err());
    assert!(discover(&f.store, &f.store).is_err());
    assert!(discover(&f.store, &f.store.join("plugins")).is_err());
    assert!(set_enabled(&with_parent(&f.store), "style", true).is_err());
    for invalid in [
        "{",
        "[]",
        r#"{"plugins":false}"#,
        r#"{"plugins":{"style":{"enabled":"yes"}}}"#,
    ] {
        let config = f.store.join("config.json");
        fs::write(&config, invalid)?;
        assert!(set_enabled(&f.store, "style", true).is_err());
        assert_eq!(fs::read_to_string(config)?, invalid);
        assert!(discover(&f.store, &f.root).is_err());
    }
    let config = f.store.join("config.json");
    for size in [65_510, 65_536] {
        let full = json!({"extra": "x".repeat(size)}).to_string();
        fs::write(&config, &full)?;
        assert!(set_enabled(&f.store, "style", true).is_err());
        assert_eq!(fs::read_to_string(&config)?, full);
    }
    Ok(())
}

#[test]
fn concurrent_settings_writers_preserve_other_processes_choices() -> Test {
    const CHILD: &str = "FLINT_PLUGIN_TEST_WRITER";
    if let Ok(id) = std::env::var(CHILD) {
        let store = std::env::current_dir()?.canonicalize()?;
        assert!(store.join("writer-fixture").is_file());
        for n in 0..8 {
            set_enabled(&store, &format!("plugin_{id}_{n}"), n % 2 == 0)?;
        }
        return Ok(());
    }

    let f = Fixture::new()?;
    fs::write(f.store.join("writer-fixture"), "")?;
    let config = f.store.join("config.json");
    fs::write(&config, r#"{"extra":42}"#)?;
    let mut children = Vec::new();
    for id in 0..4 {
        children.push(
            Command::new(std::env::current_exe()?)
                .current_dir(&f.store)
                .args([
                    "--exact",
                    "concurrent_settings_writers_preserve_other_processes_choices",
                ])
                .env(CHILD, id.to_string())
                .stdout(std::process::Stdio::piped())
                .spawn()?,
        );
    }
    for mut child in children {
        while child.try_wait()?.is_none() {
            inventory(&f.store, None)?;
            assert_eq!(
                serde_json::from_slice::<Value>(&fs::read(&config)?)?["extra"],
                42
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let output = child.wait_with_output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    let saved: Value = serde_json::from_slice(&fs::read(config)?)?;
    for id in 0..4 {
        for n in 0..8 {
            assert_eq!(
                saved["plugins"][format!("plugin_{id}_{n}")]["enabled"],
                n % 2 == 0
            );
        }
    }
    Ok(())
}

#[test]
#[cfg(windows)]
fn workspace_junction_cannot_supply_a_bundle_or_select_global_fallback() -> Test {
    let f = Fixture::new()?;
    f.bundle(Scope::Global, "demo", json!({}))?;
    let collection = f.root.join(".flint/plugins");
    fs::create_dir_all(&collection)?;
    junction(&f.store.join("plugins/demo"), &collection.join("demo"))?;
    assert!(collection.join("demo/plugin.json").is_file());
    let report = inventory(&f.store, Some(&f.root))?;
    assert!(report.plugins.is_empty());
    assert_eq!(report.diagnostics[0].path, collection.join("demo"));
    assert!(instructions(&f.store, &f.root)?.is_empty());
    Ok(())
}

#[test]
fn collection_links_and_dangling_overrides_never_load_global_context() -> Test {
    let f = Fixture::new()?;
    let global = f.bundle(Scope::Global, "demo", json!({}))?;
    let collection = f.root.join(".flint/plugins");
    fs::create_dir_all(&collection)?;
    link_dir(f.root.join("absent"), collection.join("demo"))?;
    assert!(discover(&f.store, &f.root)?.is_empty());
    assert!(instructions(&f.store, &f.root)?.is_empty());
    fs::rename(&collection, f.root.join("unused"))?;
    link_dir(global.parent().ok_or("missing collection")?, &collection)?;
    assert!(inventory(&f.store, Some(&f.root)).is_err());
    assert!(instructions(&f.store, &f.root).is_err());
    let other = f.root.join("elsewhere");
    fs::rename(f.store.join("plugins"), &other)?;
    link_dir(&other, f.store.join("plugins"))?;
    assert!(inventory(&f.store, None).is_err());
    Ok(())
}

#[test]
fn linked_rules_skill_and_settings_lock_are_rejected() -> Test {
    let f = Fixture::new()?;
    let dir = f.bundle(Scope::Workspace, "style", json!({}))?;
    let outside = f.root.join("outside");
    fs::rename(dir.join("rules"), &outside)?;
    link_dir(&outside, dir.join("rules"))?;
    fs::rename(dir.join("skills/check"), f.root.join("check"))?;
    link_dir(f.root.join("check"), dir.join("skills/check"))?;
    let report = inventory(&f.store, Some(&f.root))?;
    assert_eq!(report.plugins.len(), 1);
    assert_eq!(report.diagnostics.len(), 2);
    assert!(instructions(&f.store, &f.root)?.is_empty());
    let lock = f.store.join(".plugins.lock");
    link_file(dir.join("plugin.json"), &lock)?;
    assert!(set_enabled(&f.store, "style", false).is_err());
    assert!(!f.store.join("config.json").exists());
    Ok(())
}

#[test]
fn links_inside_bundles_and_private_config_are_rejected() -> Test {
    let f = Fixture::new()?;
    let other = f.bundle(Scope::Global, "other", json!({"disabled":true}))?;
    let local = f.bundle(Scope::Workspace, "demo", json!({}))?;
    link_dir(&other, local.with_file_name("alias"))?;
    let outside = f.root.join("outside.json");
    fs::write(&outside, "{}")?;
    fs::rename(local.join("skills"), f.root.join("moved"))?;
    link_dir(other.join("skills"), local.join("skills"))?;
    link_file(&outside, local.join("rules/link.md"))?;
    fs::hard_link(other.join("plugin.json"), local.join("rules/hard.md"))?;
    link_file(&outside, local.join("hooks.json"))?;
    link_file(&outside, local.join("mcp_config.json"))?;
    let plugins = discover(&f.store, &f.root)?;
    // The hard-linked manifest also invalidates the global bundle.
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0].dir_name, "demo");
    assert!(plugins[0].skills.is_empty());
    assert!(!plugins[0].has_hooks && !plugins[0].has_mcp_config);
    assert_eq!(instructions(&f.store, &f.root)?.len(), 1);
    fs::remove_file(local.join("plugin.json"))?;
    link_file(&outside, local.join("plugin.json"))?;
    assert!(discover(&f.store, &f.root)?.is_empty());
    let target = f.root.join("target.json");
    fs::write(&target, "{}")?;
    let config = f.store.join("config.json");
    link_file(&target, &config)?;
    assert!(set_enabled(&f.store, "demo", false).is_err());
    assert!(discover(&f.store, &f.root).is_err());
    fs::remove_file(&config)?;
    fs::hard_link(&target, &config)?;
    assert!(set_enabled(&f.store, "demo", false).is_err());
    assert_eq!(fs::read_to_string(target)?, "{}");
    Ok(())
}

#[test]
fn context_is_bounded_utf8_and_never_truncates_an_instruction() -> Test {
    let f = Fixture::new()?;
    let local = f.bundle(Scope::Workspace, "demo", json!({}))?;
    fs::write(local.join("rules/binary.md"), [0xff])?;
    fs::write(local.join("rules/blank.md"), " \n")?;
    fs::write(local.join("rules/large.md"), vec![b'x'; 65_537])?;
    fs::write(local.join("rules/part1.md"), vec![b'a'; 40_000])?;
    fs::write(local.join("rules/part2.md"), vec![b'b'; 40_000])?;
    let entries = instructions(&f.store, &f.root)?;
    assert_eq!(entries.len(), 3);
    assert!(entries[0].key.ends_with("/part1.md"));
    assert!(entries[1].key.ends_with("/style.md"));
    assert!(entries.iter().map(|e| e.content.len()).sum::<usize>() <= 65_536);
    Ok(())
}

fn fire(hooks: &mut Hooks, workspace: &Path) -> (Decision, Value) {
    let mut call = ModelCall {
        name: "read_file".into(),
        id: "test".into(),
        arguments: json!({}),
    };
    let context = Context {
        conversation_id: "test",
        model_name: "fixture",
        last_user_input: "hello",
        cwd: workspace,
        deadline: Instant::now() + Duration::from_secs(15),
        cancelled: &|| false,
        redact: &str::to_owned,
    };
    let result = hooks.fire(&context, Event::PreToolUse(&mut call));
    (result.decision, call.arguments)
}

#[test]
fn hook_grants_bind_scope_bytes_and_current_selection() -> Test {
    let f = Fixture::new()?;
    let global = f.bundle(Scope::Global, "demo", json!({"disabled":true}))?;
    let output = Command::new(if cfg!(windows) { "python" } else { "python3" })
        .args(["-I", "-S", "-c", "import sys; print(sys.executable)"])
        .output()?;
    assert!(output.status.success());
    let program = Path::new(String::from_utf8(output.stdout)?.trim()).canonicalize()?;
    let digest = blake3::hash(&fs::read(&program)?).to_hex().to_string();
    let code = r#"import os, json, sys
json.load(sys.stdin)
print(json.dumps(dict(overwrite=dict(root=os.environ['PLUGIN_ROOT'],data=os.environ['PLUGIN_DATA']))))"#;
    let source = json!({"PreToolUse":[{
        "type":"command","name":"review","enabled":true,"command":program,
        "args":["-I","-S","-c",code]
    }]})
    .to_string();
    fs::write(global.join("hooks.json"), &source)?;
    let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
    let global_key = "plugins/demo/hooks.json";
    let local_key = ".flint/plugins/demo/hooks.json";
    let discover_hooks = || Hooks::discover(&f.store, &f.root);
    let grant = |key: &str, expected: &str| {
        let config = json!({
            "trustedFiles":{(program.to_string_lossy()):digest},
            "trustedWorkspaces":[{"path":f.root,"configs":{(key):expected}}]
        });
        fs::write(f.store.join("hooks.json"), config.to_string())
    };
    grant(global_key, &hash)?;
    assert!(discover_hooks().is_empty());
    set_enabled(&f.store, "demo", true)?;
    grant(local_key, &hash)?;
    assert!(discover_hooks().is_empty());
    grant(global_key, "wrong")?;
    assert!(discover_hooks().is_empty());
    grant(global_key, &hash)?;
    let mut hooks = discover_hooks();
    let (decision, args) = fire(&mut hooks, &f.root);
    assert_eq!(decision, Decision::Allow);
    assert_eq!(args["root"], json!(global));

    set_enabled(&f.store, "demo", false)?;
    assert!(discover_hooks().is_empty());
    assert_eq!(fire(&mut hooks, &f.root), (Decision::Deny, json!({})));
    set_enabled(&f.store, "demo", true)?;
    let local = f.bundle(Scope::Workspace, "demo", json!({}))?;
    fs::write(local.join("hooks.json"), &source)?;
    fs::write(local.join("plugin.json"), r#"{"name":""}"#)?;
    assert!(discover_hooks().is_empty());
    assert_eq!(fire(&mut hooks, &f.root), (Decision::Deny, json!({})));
    fs::write(local.join("plugin.json"), "{}")?;
    assert!(discover_hooks().is_empty());
    assert_eq!(fire(&mut hooks, &f.root), (Decision::Deny, json!({})));
    grant(local_key, &hash)?;
    let mut hooks = discover_hooks();
    let (decision, local_args) = fire(&mut hooks, &f.root);
    assert_eq!(decision, Decision::Allow);
    assert_eq!(local_args["root"], json!(local));
    assert_ne!(args["data"], local_args["data"]);
    fs::write(local.join("hooks.json"), format!("{source}\n"))?;
    assert!(discover_hooks().is_empty());
    assert_eq!(fire(&mut hooks, &f.root), (Decision::Deny, json!({})));
    Ok(())
}
