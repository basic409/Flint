use flint_core::{
    ModelCall,
    hooks::{Context, Decision, Event, Hooks},
    plugins::{Manifest, Scope, discover, instructions, set_enabled},
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
#[cfg(windows)]
use std::os::windows::fs::{symlink_dir as link_dir, symlink_file as link_file};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

type Test = Result<(), Box<dyn std::error::Error>>;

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
        fs::write(dir.join("rules/AGENTS.md"), "Format code")?;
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
            "plugins/global/rules/AGENTS.md",
            "plugins/global/skills/check/SKILL.md",
            "plugins/local/rules/AGENTS.md",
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
    let manifest = json!({"name":"../../display","disabled":true});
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
    for bad in ["{", "null", r#"{"disabled":1}"#, r#"{"author":[]}"#] {
        fs::write(dir.join("plugin.json"), bad)?;
        assert!(discover(&f.store, &f.root)?.is_empty());
    }
    fs::write(dir.join("plugin.json"), vec![b' '; 65_537])?;
    assert!(discover(&f.store, &f.root)?.is_empty());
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
    for name in ["", "..", "../demo", "a/b", r"a\b", "a:b", "."] {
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
    assert!(entries[1].key.ends_with("/part1.md"));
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
