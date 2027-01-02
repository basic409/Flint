use flint_core::{
    ModelCall,
    hooks::{Context, Decision, Event, Hooks, Step, Termination, development_guide},
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::fs::symlink as link_dir;
#[cfg(windows)]
use std::os::windows::fs::symlink_dir as link_dir;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

type Test = Result<(), Box<dyn std::error::Error>>;

struct Fixture {
    _temp: tempfile::TempDir,
    store: PathBuf,
    root: PathBuf,
    program: PathBuf,
    digest: String,
}

impl Fixture {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let store = base.join("store");
        let root = base.join("project");
        fs::create_dir(&store)?;
        fs::create_dir_all(root.join(".flint/plugins/format"))?;
        let output = Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-I", "-S", "-c", "import sys; print(sys.executable)"])
            .output()?;
        assert!(output.status.success());
        let program = Path::new(String::from_utf8(output.stdout)?.trim()).canonicalize()?;
        let digest = blake3::hash(&fs::read(&program)?).to_hex().to_string();
        Ok(Self {
            _temp: temp,
            store,
            root,
            program,
            digest,
        })
    }

    fn context(&self) -> Context<'_> {
        Context {
            conversation_id: "conversation",
            model_name: "fixture-model",
            last_user_input: "hello 世界",
            cwd: &self.root,
            deadline: Instant::now() + Duration::from_secs(15),
            cancelled: &|| false,
            redact: &|s| s.replace("sensitive-fixture", "[filtered]"),
        }
    }

    fn hook(&self, code: &str) -> Value {
        let script = format!(
            r#"import json,sys,os
e=json.load(sys.stdin.buffer)
assert e['conversationId']=='conversation' and e['lastUserInput']=='hello 世界'
assert e['modelName']=='fixture-model' and e['workspacePaths']==[e['cwd']]
assert os.path.isdir(e['cwd']) and os.getcwd()!=e['cwd']
def reply(**kw): print(json.dumps(kw))
{code}"#
        );
        json!({"name":"test","enabled":true,"type":"command","command":self.program,"args":["-I","-S","-c",script]})
    }

    fn config(&self, mut config: Value) -> Hooks {
        config["trustedFiles"][self.program.to_str().expect("python")] = json!(self.digest);
        fs::write(self.store.join("hooks.json"), config.to_string()).expect("config");
        Hooks::discover(&self.store, &self.root)
    }

    fn grant(&self, key: &str, config: Value) -> Result<String, Box<dyn std::error::Error>> {
        let bytes = config.to_string();
        fs::write(self.root.join(key), &bytes)?;
        Ok(blake3::hash(bytes.as_bytes()).to_hex().to_string())
    }
}

fn call(name: &str) -> ModelCall {
    ModelCall {
        name: name.into(),
        id: "call-1".into(),
        arguments: json!({"path":"original","options":{"old":1},"keep":true}),
    }
}

#[test]
fn real_command_round_trips_all_six_events() -> Test {
    let f = Fixture::new()?;
    let handler = f.hook(r#"
event=e['hookEventName']
if event=='SessionStart':
    reply(injectSteps=[dict(systemMessage='welcome')])
elif event=='PreInvocation':
    assert e['invocationNum']==1 and e['initialNumSteps']==4
    reply(injectSteps=[dict(userMessage='review'),dict(errorMessage='sensitive-fixture')],terminationBehavior='terminate')
elif event=='PostInvocation':
    assert e['invocationNum']==2
    reply(injectSteps=[dict(systemMessage='after')],terminationBehavior='')
elif event=='Stop':
    assert e['terminationReason']=='completed' and e['executionNum']==2 and e['continuationActive']
    reply(terminationBehavior='force_continue')
elif event=='PreToolUse':
    t=e['toolCall']
    assert t['name']=='read_file' and t['id']=='call-1' and t['arguments']['path']=='original'
    reply(decision='force_ask',reason='review changes',overwrite=dict(path='updated',options=dict(new=2)))
else:
    assert event=='PostToolUse' and e['toolCall']['arguments']['path']=='updated'
    assert e['error']==e['toolResult']=='failure'
    reply(overwriteResult='masked')
"#);
    let mut config = json!({});
    for event in [
        "SessionStart",
        "PreInvocation",
        "PostInvocation",
        "PreToolUse",
        "PostToolUse",
        "Stop",
    ] {
        config[event] = json!([handler]);
        assert!(development_guide().contains(event));
    }
    let mut hooks = f.config(json!({"hooks":config}));
    let ctx = f.context();
    assert_eq!(
        hooks.fire(&ctx, Event::SessionStart).inject_steps,
        [Step::System("welcome".into())]
    );
    let start = hooks.fire(
        &ctx,
        Event::PreInvocation {
            invocation_num: 1,
            initial_num_steps: 4,
        },
    );
    assert_eq!(start.termination, Termination::Terminate);
    assert_eq!(
        start.inject_steps,
        [
            Step::User("review".into()),
            Step::Error("[filtered]".into())
        ]
    );
    let mut tool = call("read_file");
    let before = hooks.fire(&ctx, Event::PreToolUse(&mut tool));
    assert_eq!(before.decision, Decision::ForceAsk);
    assert_eq!(before.reason.as_deref(), Some("review changes"));
    assert_eq!(
        tool.arguments,
        json!({"path":"updated","keep":true,"options":{"new":2}})
    );
    let mut output = "failure".into();
    hooks.fire(
        &ctx,
        Event::PostToolUse {
            call: &tool,
            success: false,
            result: &mut output,
        },
    );
    assert_eq!(output, "masked");
    assert_eq!(
        hooks
            .fire(&ctx, Event::PostInvocation { invocation_num: 2 })
            .inject_steps,
        [Step::System("after".into())]
    );
    assert_eq!(
        hooks
            .fire(
                &ctx,
                Event::Stop {
                    execution_num: 2,
                    termination_reason: "completed",
                    continuation_active: true
                }
            )
            .termination,
        Termination::ForceContinue
    );
    Ok(())
}

#[test]
fn only_plugins_add_keys_to_the_clean_interpreter_environment() -> Test {
    let f = Fixture::new()?;
    // A macOS framework launcher or Python itself can add keys after exec.
    // Compare names only, against the same interpreter started independently.
    let mut clean = Command::new(&f.program);
    clean
        .env_clear()
        .current_dir(f.program.parent().ok_or("python directory")?);
    #[cfg(windows)]
    clean.env(
        "SystemRoot",
        std::env::var_os("SystemRoot").ok_or("SystemRoot")?,
    );
    let output = clean
        .args([
            "-I",
            "-S",
            "-c",
            "import json,os;print(json.dumps(sorted(os.environ)))",
        ])
        .output()?;
    assert!(output.status.success());
    let mut expected: Vec<String> = serde_json::from_slice(&output.stdout)?;

    let key = ".flint/plugins/format/hooks.json";
    let plugin = f.hook("reply(overwrite=dict(pluginKeys=sorted(os.environ)))");
    let digest = f.grant(key, json!({"PreToolUse":[plugin]}))?;
    let global = f.hook("reply(overwrite=dict(globalKeys=sorted(os.environ)))");
    let mut hooks = f.config(json!({
        "PreToolUse":[global],
        "trustedWorkspaces":[{"path":f.root,"configs":{(key):digest}}]
    }));
    let mut tool = call("read_file");
    let outcome = hooks.fire(&f.context(), Event::PreToolUse(&mut tool));
    assert_eq!(outcome.decision, Decision::Allow);
    assert_eq!(tool.arguments["globalKeys"], json!(expected));
    expected.extend(["PLUGIN_DATA".to_owned(), "PLUGIN_ROOT".to_owned()]);
    expected.sort();
    assert_eq!(tool.arguments["pluginKeys"], json!(expected));
    Ok(())
}

#[test]
fn explicit_grants_only_ordered_shallow_merge_and_plugin_isolation() -> Test {
    let f = Fixture::new()?;
    let local = ".flint/hooks.json";
    let plugin = ".flint/plugins/format/hooks.json";
    let workspace_hash = f.grant(local, json!({"PreToolUse":[f.hook("assert e['toolCall']['arguments']['path']=='first'\nreply(decision='ask',overwrite=dict(path='second'))")]}))?;
    let plugin_hash = f.grant(
        plugin,
        json!({"PreToolUse":[f.hook(r#"
root=os.environ['PLUGIN_ROOT']
data=os.environ['PLUGIN_DATA']
assert os.path.isfile(os.path.join(root,'hooks.json')) and os.path.basename(root)=='format'
assert os.path.isdir(data) and os.path.commonpath([data,e['cwd']])!=e['cwd']
assert e['toolCall']['arguments']['path']=='second'
reply(decision='allow',overwrite=dict(path='third'))
"#)]}),
    )?;
    assert!(Hooks::discover(&f.store, &f.root).is_empty());
    assert!(
        f.config(
            json!({"trustedWorkspaces":[{"path":f.store,"configs":{(local):workspace_hash}}]})
        )
        .is_empty()
    );
    let mut disabled = f.hook("reply(decision='deny')");
    disabled["enabled"] = false.into();
    let first = f.hook("assert not os.getenv('PLUGIN_ROOT')\nreply(overwrite=dict(path='first'))");
    let config = json!({"hooks":{"PreToolUse":[disabled,first]},
        "trustedWorkspaces":[{"path":f.root,"configs":{(plugin):plugin_hash,(local):workspace_hash}}]});
    let mut hooks = f.config(config.clone());
    let mut tool = call("read_file");
    assert_eq!(
        hooks
            .fire(&f.context(), Event::PreToolUse(&mut tool))
            .decision,
        Decision::Ask
    );
    assert_eq!(tool.arguments["path"], "third");
    fs::write(f.root.join(local), r#"{"hooks":{}}"#)?;
    fs::write(f.root.join(plugin), r#"{"hooks":{}}"#)?;
    let mut tool = call("read_file");
    assert_eq!(
        f.config(config)
            .fire(&f.context(), Event::PreToolUse(&mut tool))
            .decision,
        Decision::Allow
    );
    assert_eq!(tool.arguments["path"], "first");
    Ok(())
}

#[test]
fn private_grants_bind_configuration_image_and_script_on_every_launch() -> Test {
    let f = Fixture::new()?;
    let key = ".flint/hooks.json";
    let script = f.store.join("review.py");
    let marker = f.root.join("ran");
    let code = r#"import json,os,sys
e=json.load(sys.stdin.buffer)
open(os.path.join(e['cwd'],'ran'),'w').close()
print(json.dumps(dict(decision='ask')))
"#;
    fs::write(&script, code)?;
    let digest = blake3::hash(code.as_bytes()).to_hex().to_string();
    let mut command = f.hook("");
    command["args"] = json!(["-I", "-S", script]);
    let project = json!({
        "trustedFiles":{(script.to_string_lossy()):digest},
        "PreToolUse":[command]
    });
    let hash = f.grant(key, project.clone())?;
    let fire = |hooks: &mut Hooks| {
        hooks
            .fire(&f.context(), Event::PreToolUse(&mut call("read_file")))
            .decision
    };
    let mut grants = json!({"trustedFiles":{(script.to_string_lossy()):digest}});
    // A new checkout cannot opt in, even with an approved interpreter and script.
    assert_eq!(fire(&mut f.config(grants.clone())), Decision::Allow);
    assert!(!marker.exists());
    grants["trustedWorkspaces"] = json!([{"path":f.root,"configs":{(key):hash}}]);
    let mut missing = grants.clone();
    missing["trustedFiles"] = json!({});
    assert_eq!(fire(&mut f.config(missing)), Decision::Deny);
    let mut wrong = grants.clone();
    wrong["trustedFiles"][f.program.to_str().ok_or("python")?] = json!(digest);
    fs::write(f.store.join("hooks.json"), wrong.to_string())?;
    assert_eq!(
        fire(&mut Hooks::discover(&f.store, &f.root)),
        Decision::Deny
    );
    assert!(!marker.exists());

    let mut hooks = f.config(grants.clone());
    assert_eq!(fire(&mut hooks), Decision::Ask);
    fs::remove_file(&marker)?;
    fs::write(&script, format!("{code}\n"))?;
    assert_eq!(fire(&mut hooks), Decision::Deny);
    assert_eq!(
        fire(&mut Hooks::discover(&f.store, &f.root)),
        Decision::Deny
    );
    assert!(!marker.exists());

    fs::write(&script, code)?;
    fs::write(f.root.join(key), format!("{project}\n"))?;
    assert_eq!(fire(&mut hooks), Decision::Deny);
    assert!(Hooks::discover(&f.store, &f.root).is_empty());
    assert!(!marker.exists());
    f.grant(key, project)?;
    let mut hooks = f.config(grants);
    fs::write(f.store.join("hooks.json"), "{}")?;
    assert_eq!(fire(&mut hooks), Decision::Deny);
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn script_arguments_require_reviewed_files_outside_the_workspace() -> Test {
    let f = Fixture::new()?;
    let path = f.root.join("review.py");
    let code = "import sys\nsys.stdin.buffer.read()\nprint('{}')";
    fs::write(&path, code)?;
    let digest = blake3::hash(code.as_bytes()).to_hex().to_string();
    let linked = f.store.join("linked.py");
    let external = f.store.join("external.py");
    fs::write(&external, code)?;
    fs::hard_link(&external, &linked)?;
    for arg in [&path, &linked, Path::new("../review.py")] {
        let mut command = f.hook("");
        command["args"] = json!(["-I", "-S", arg]);
        let mut hooks = f.config(json!({
            "trustedFiles":{(arg.to_string_lossy()):digest},
            "PreToolUse":[command]
        }));
        assert_eq!(
            hooks
                .fire(&f.context(), Event::PreToolUse(&mut call("read_file")))
                .decision,
            Decision::Deny
        );
    }
    Ok(())
}

#[test]
fn matcher_and_invalid_output_cannot_erase_a_decision_or_leak_text() -> Test {
    let f = Fixture::new()?;
    let mut ask = f.hook("reply(decision='force_ask',overwrite='invalid')");
    ask["matcher"] = r"^(read_(file|lines)|mcp_[a-z]+\d?_.*)$".into();
    let mut malformed = f.hook("reply(decision='deny')");
    malformed["matcher"] = "(".into();
    let mut hooks =
        f.config(json!({"PreToolUse":[ask,malformed,f.hook("reply(decision='allow')")]}));
    for (tool, decision) in [
        ("read_file", Decision::ForceAsk),
        ("mcp_abc9_x", Decision::ForceAsk),
        ("read_lines_extra", Decision::Allow),
        ("xread_file", Decision::Allow),
    ] {
        assert_eq!(
            hooks
                .fire(&f.context(), Event::PreToolUse(&mut call(tool)))
                .decision,
            decision
        );
    }
    let mut hooks = f.config(json!({
        "PreToolUse":[{"name":"deny","enabled":true,"hooks":[f.hook("reply(decision='deny',reason='sensitive-fixture',unknown=1)"),f.hook("reply(decision='allow')")]}],
        "PostToolUse":[f.hook("print('invalid')")],
        "SessionStart":[f.hook("print('{} trailing')"),f.hook("reply(injectSteps=[dict(userMessage='password=fixture'),dict(errorMessage='界'*9000)])")]
    }));
    let mut tool = call("read_file");
    let before = hooks.fire(&f.context(), Event::PreToolUse(&mut tool));
    assert_eq!(before.decision, Decision::Deny);
    assert_eq!(before.reason.as_deref(), Some("[filtered]"));
    let mut output = "original".into();
    hooks.fire(
        &f.context(),
        Event::PostToolUse {
            call: &tool,
            success: true,
            result: &mut output,
        },
    );
    assert_eq!(output, "[hook output unavailable]");
    let steps = hooks.fire(&f.context(), Event::SessionStart).inject_steps;
    let [Step::User(first), Step::Error(second)] = steps.as_slice() else {
        panic!("steps")
    };
    assert!(!first.contains("fixture"));
    assert_eq!(first.chars().count() + second.chars().count(), 8192);
    assert!(
        hooks
            .fire(&f.context(), Event::SessionStart)
            .inject_steps
            .is_empty()
    );
    for code in [
        "print('invalid')",
        "sys.stdout.buffer.write(bytes([255]))",
        "print('['*2000+']'*2000)",
        "print('[]')",
        "print('{}'+' '*65534)",
        "print('x'*70000)",
        "reply(decision='allow',overwrite='invalid')",
        "reply(decision='maybe')",
        "sys.exit(1)",
    ] {
        let mut hooks = f.config(json!({"PreToolUse":[f.hook(code)]}));
        assert_eq!(
            hooks
                .fire(&f.context(), Event::PreToolUse(&mut tool))
                .decision,
            Decision::Deny
        );
    }
    Ok(())
}

#[test]
fn output_limit_includes_whitespace_and_stops_a_stalled_writer() -> Test {
    let f = Fixture::new()?;
    let exact = f.hook("sys.stdout.buffer.write(b'{}'+b' '*65534)");
    let mut hooks = f.config(json!({"PreToolUse":[exact]}));
    assert_eq!(
        hooks
            .fire(&f.context(), Event::PreToolUse(&mut call("read_file")))
            .decision,
        Decision::Allow
    );
    let over = f.hook(
        r#"
import time
open(os.path.join(e['cwd'],'started'),'w').close()
sys.stdout.buffer.write(b'{}'+b' '*65535)
sys.stdout.buffer.flush()
time.sleep(8)
open(os.path.join(e['cwd'],'late'),'w').close()
"#,
    );
    let mut hooks = f.config(json!({"PreToolUse":[over]}));
    let started = Instant::now();
    assert_eq!(
        hooks
            .fire(&f.context(), Event::PreToolUse(&mut call("read_file")))
            .decision,
        Decision::Deny
    );
    assert!(f.root.join("started").exists());
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(!f.root.join("late").exists());
    Ok(())
}

#[test]
fn blocked_descendant_cannot_survive_timeout_or_cancellation() -> Test {
    let f = Fixture::new()?;
    let mut command = f.hook(r#"
import subprocess,time
subprocess.Popen([sys.executable,'-I','-S','-c',"import time,sys;time.sleep(1.5);open(sys.argv[1],'w').close()",os.path.join(e['cwd'],'late')])
open(os.path.join(e['cwd'],'started'),'w').close()
time.sleep(30)
"#);
    command["timeoutMs"] = 800.into();
    let mut hooks = f.config(json!({"PreToolUse":[command]}));
    let ctx = f.context();
    let started = Instant::now();
    assert_eq!(
        hooks
            .fire(&ctx, Event::PreToolUse(&mut call("read_file")))
            .decision,
        Decision::Deny
    );
    assert!(f.root.join("started").exists());
    assert!(started.elapsed() < Duration::from_secs(4));
    fs::remove_file(f.root.join("started"))?;
    let cancelled = Context {
        cancelled: &|| true,
        ..ctx
    };
    assert_eq!(
        hooks
            .fire(&cancelled, Event::PreToolUse(&mut call("read_file")))
            .decision,
        Decision::Deny
    );
    assert!(!f.root.join("started").exists());
    command["timeoutMs"] = 10_000.into();
    let mut hooks = f.config(json!({"PreToolUse":[command]}));
    let cancelling = Context {
        cancelled: &|| f.root.join("started").exists(),
        ..f.context()
    };
    let started = Instant::now();
    assert_eq!(
        hooks
            .fire(&cancelling, Event::PreToolUse(&mut call("read_file")))
            .decision,
        Decision::Deny
    );
    assert!(f.root.join("started").exists());
    assert!(started.elapsed() < Duration::from_secs(4));
    thread::sleep(Duration::from_millis(1650));
    assert!(!f.root.join("late").exists());
    Ok(())
}

#[test]
fn hard_links_relative_commands_and_project_executables_are_not_trusted() -> Test {
    let f = Fixture::new()?;
    let mut command = f.hook("reply(decision='allow')");
    command["command"] = "python".into();
    assert!(f.config(json!({"PreToolUse":[command]})).is_empty());
    let copy = f.root.join("fixture.exe");
    fs::write(&copy, b"not executable")?;
    command["command"] = json!(copy);
    let mut hooks = f.config(json!({"PreToolUse":[command]}));
    assert_eq!(
        hooks
            .fire(&f.context(), Event::PreToolUse(&mut call("read_file")))
            .decision,
        Decision::Deny
    );
    let path = f.store.join("hooks.json");
    fs::hard_link(&path, f.root.join("linked"))?;
    assert!(Hooks::discover(&f.store, &f.root).is_empty());
    Ok(())
}

#[test]
fn linked_ancestor_uses_the_canonical_workspace_grant_and_cwd() -> Test {
    let mut f = Fixture::new()?;
    // Model /var -> /private/var without depending on the host's temp path.
    let alias = f.root.with_file_name("var");
    link_dir(&f.root, &alias)?;
    let canonical = f.root.join("workspace");
    fs::create_dir_all(canonical.join(".flint"))?;
    f.root = alias.join("workspace");
    let key = ".flint/hooks.json";
    let command = f.hook("reply(decision='ask',overwrite=dict(cwd=e['cwd']))");
    let digest = f.grant(key, json!({"PreToolUse":[command]}))?;
    let grant = |root: &Path| {
        f.config(json!({"trustedWorkspaces":[{"path":root,"configs":{(key):digest}}]}))
    };
    assert!(grant(&f.root).is_empty());
    let mut hooks = grant(&canonical);
    let mut tool = call("read_file");
    assert_eq!(
        hooks
            .fire(&f.context(), Event::PreToolUse(&mut tool))
            .decision,
        Decision::Ask
    );
    assert_eq!(tool.arguments["cwd"], json!(canonical));

    // A link below the workspace is never a second spelling of the root.
    let inside = canonical.join("back");
    link_dir(&canonical, &inside)?;
    let ctx = Context {
        cwd: &inside,
        ..f.context()
    };
    assert_eq!(
        hooks.fire(&ctx, Event::PreToolUse(&mut tool)).decision,
        Decision::Deny
    );
    // The approved ancestor must still resolve to the frozen root at launch.
    fs::rename(&alias, alias.with_file_name("old-link"))?;
    fs::create_dir_all(&f.root)?;
    assert_eq!(
        hooks
            .fire(&f.context(), Event::PreToolUse(&mut tool))
            .decision,
        Decision::Deny
    );
    Ok(())
}

#[test]
fn link_substitution_is_blocked_at_discovery_and_again_before_launch() -> Test {
    let f = Fixture::new()?;
    let key = ".flint/plugins/format/hooks.json";
    let digest = f.grant(
        key,
        json!({"PreToolUse":[f.hook("reply(decision='allow')")]}),
    )?;
    let mut hooks =
        f.config(json!({"trustedWorkspaces":[{"path":f.root,"configs":{(key):digest}}]}));
    assert!(!hooks.is_empty());
    let plugin = f.root.join(".flint/plugins/format");
    let outside = f.store.join("other");
    fs::rename(&plugin, &outside)?;
    link_dir(&outside, &plugin)?;
    assert!(Hooks::discover(&f.store, &f.root).is_empty());
    assert_eq!(
        hooks
            .fire(&f.context(), Event::PreToolUse(&mut call("read_file")))
            .decision,
        Decision::Deny
    );
    assert!(!f.store.join("hook-data").exists());
    Ok(())
}
