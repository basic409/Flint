use flint_core::{
    ModelCall,
    hooks::{Context, Decision, Event, Hooks, Step, Termination, development_guide},
};
use serde_json::{Value, json};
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
        Ok(Self {
            _temp: temp,
            store,
            root,
            program,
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
assert not any(key.upper() in ('PATH','USERPROFILE','HOME','CARGO','CARGO_TARGET_DIR') or any(word in key.upper() for word in ('KEY','TOKEN','SECRET')) for key in os.environ)
def reply(**kw): print(json.dumps(kw))
{code}"#
        );
        json!({"name":"test","enabled":true,"type":"command","command":self.program,"args":["-I","-S","-c",script]})
    }

    fn config(&self, config: Value) -> Hooks {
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
        "print('x'*70000)",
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
    thread::sleep(Duration::from_millis(1650));
    assert!(!f.root.join("late").exists());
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
fn link_substitution_is_blocked_at_discovery_and_again_before_launch() -> Test {
    #[cfg(unix)]
    use std::os::unix::fs::symlink as link;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_dir as link;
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
    link(&outside, &plugin)?;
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
