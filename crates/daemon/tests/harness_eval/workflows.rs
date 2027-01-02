//! Desktop turns crossing the trusted hook and local engine process boundaries.
use super::fixture::{Harness, MODEL, TURN, Test, loopback_model};
use flint_protocol::{
    BackendControl, CliEngineKind, CliEngineProfile, DesktopCommand as Command, ModelRole, Payload,
    RoleRouting, StepState, TaskState,
};
use flint_storage::{PermissionRequestState, UsageScope};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command as Process};

fn install_hook(store: &Path) -> Test {
    let output = Process::new(if cfg!(windows) { "python" } else { "python3" })
        .args(["-I", "-S", "-c", "import sys; print(sys.executable)"])
        .output()?;
    assert!(output.status.success());
    let python = Path::new(String::from_utf8(output.stdout)?.trim()).canonicalize()?;
    let script = store.canonicalize()?.join("gate.py");
    let code = r#"
import json, sys
event = json.load(sys.stdin.buffer)
assert event["hookEventName"] == "PreToolUse"
call = event["toolCall"]
path = call["arguments"]["path"]
if call["name"] == "read_file" and path == "draft.txt":
    print(json.dumps(dict(decision="allow", overwrite=dict(path="reviewed.txt"))))
elif call["name"] == "create_file" and path == "blocked.txt":
    print(json.dumps(dict(decision="deny", reason="review required")))
elif call["name"] == "create_file" and path == "broken.txt":
    print('{"decision":"allow"} trailing garbage')
else:
    print('{}')
"#;
    fs::write(&script, code)?;
    let config = json!({
        "trustedFiles":{
            (python.to_string_lossy()):blake3::hash(&fs::read(&python)?).to_hex().to_string(),
            (script.to_string_lossy()):blake3::hash(code.as_bytes()).to_hex().to_string()
        },
        "PreToolUse":[{"name":"gate","enabled":true,"type":"command",
                       "command":python,"args":["-I","-S",script]}]
    });
    fs::write(store.join("hooks.json"), config.to_string())?;
    Ok(())
}

pub fn pre_tool(h: &mut Harness) -> Test {
    install_hook(&h.store)?;
    fs::write(h.root.join("draft.txt"), "unreviewed-body")?;
    fs::write(h.root.join("reviewed.txt"), "approved-body")?;
    h.send("Read the draft and create two review copies")?;
    h.request()?.calls(&[
        ("read_file", json!({"path":"draft.txt"})),
        ("create_file", json!({"path":"blocked.txt","text":"copy"})),
        ("create_file", json!({"path":"broken.txt","text":"copy"})),
    ])?;

    // A missing hook, a blanket denial and accepting a valid JSON prefix
    // must all be distinguishable on the provider's next request.
    let follow_up = h.request()?;
    let messages = follow_up.body["messages"]
        .as_array()
        .ok_or("missing transcript")?;
    let results: Vec<_> = messages.iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(results.len(), 3);
    for (index, result) in results.iter().enumerate() {
        assert_eq!(result["tool_call_id"], format!("call-1-{index}"));
    }
    assert!(
        results[0]["content"]
            .as_str()
            .is_some_and(|s| s.contains("approved-body"))
    );
    assert!(
        results[1]["content"]
            .as_str()
            .is_some_and(|s| s.contains("Denied by hook. review required"))
    );
    assert!(
        results[2]["content"]
            .as_str()
            .is_some_and(|s| s.contains("Denied by hook."))
    );
    assert!(!follow_up.body.to_string().contains("unreviewed-body"));
    follow_up.answer()?;
    h.finish(TaskState::Failed)?;
    assert_eq!(h.tools(), [true, false, false]);
    assert!(
        !h.events
            .iter()
            .any(|e| matches!(e, Payload::CheckpointSaved { .. }))
    );
    assert!(h.history()?.session_snapshots(&h.session)?.0.is_empty());
    for path in ["blocked.txt", "broken.txt"] {
        assert!(!h.root.join(path).try_exists()?);
    }
    Ok(())
}

const WORKER: &str = "worker";

fn approve_worker(h: &mut Harness, program: &Path) -> Test {
    h.until(|e| matches!(e, Payload::ApprovalRequested { .. }))?;
    let Some(Payload::ApprovalRequested {
        request_id,
        operation,
        target,
        arguments,
        ..
    }) = h.events.last()
    else {
        return Err("missing local engine approval".into());
    };
    assert_eq!(operation, "cli_engine");
    assert_eq!(arguments, &[WORKER]);
    assert_eq!(fs::canonicalize(target)?, fs::canonicalize(program)?);
    let id = request_id.clone();
    let audit = h
        .history()?
        .permission_request(&id)?
        .ok_or("missing CLI ticket")?;
    assert_eq!(audit.state, PermissionRequestState::Pending);
    assert_eq!(audit.session_id, h.session);
    assert_eq!(audit.turn_id, TURN);
    h.client.command(&Command::Control {
        session_id: h.session.clone(),
        command: BackendControl::Reply {
            task_id: TURN.into(),
            request_id: id.clone(),
            approved: true,
        },
    })?;
    h.until(|e| matches!(e, Payload::ApprovalResolved { request_id, approved: true } if request_id == &id))?;
    let consumed = h
        .history()?
        .permission_request(&id)?
        .ok_or("missing CLI audit")?;
    assert_eq!(consumed.state, PermissionRequestState::Consumed);
    Ok(())
}

fn check_report(body: &Value, step: &str, summary: &str, files: Value) -> Test {
    let message = body["messages"]
        .as_array()
        .and_then(|m| m.last())
        .ok_or("missing review")?;
    assert_eq!(message["role"], "tool");
    let report: Value = serde_json::from_str(message["content"].as_str().ok_or("missing report")?)?;
    assert_eq!(report["step_id"], step);
    assert_eq!(report["summary"], summary);
    assert_eq!(report["workspace_verified"], true);
    assert_eq!(report["changed_files"], files);
    Ok(())
}

pub fn cross_engine(h: &mut Harness) -> Test {
    // Reuse the matrix's standalone driver. It never launches a user CLI.
    let bin = h.root.with_file_name("bin");
    fs::create_dir(&bin)?;
    let program = bin.join(format!("local{}", std::env::consts::EXE_SUFFIX));
    let status = Process::new("rustc")
        .args(["--edition=2024", "tests/fixtures/engines.rs", "-o"])
        .arg(&program)
        .status()?;
    assert!(status.success(), "compile local driver");
    h.client.command(&Command::SaveCliEngineProfile {
        profile: CliEngineProfile {
            id: WORKER.into(),
            name: WORKER.into(),
            kind: CliEngineKind::Custom,
            program: program.display().to_string(),
            args: vec![WORKER.into()],
            enabled: true,
            detected_version: None,
            verified_digest_short: None,
        },
    })?;
    h.client.command(&Command::SetRouting {
        routing: RoleRouting {
            planner: Some(loopback_model()),
            executor_cli: Some(WORKER.into()),
            ..RoleRouting::default()
        },
    })?;
    h.send_as(ModelRole::Planner, "Write result.txt and review the result")?;
    let planner = h.request()?;
    let tools = planner.body["tools"]
        .as_array()
        .ok_or("missing planner tools")?;
    let offers = |name: &str| tools.iter().any(|t| t["function"]["name"] == name);
    assert!(offers("delegate_task") && !offers("create_file"));
    planner.calls(&[(
        "set_plan_outline",
        json!({"steps":[
            {"id":"edit","title":"Write result"},
            {"id":"check","title":"Review result"}
        ]}),
    )])?;
    h.request()?.calls(&[(
        "delegate_task",
        json!({
            "description":"write the file", "paths":["result.txt"], "outline_step_id":"edit"
        }),
    )])?;
    let target = h.root.join("result.txt");
    assert!(!target.try_exists()?);
    approve_worker(h, &program)?;
    approve_worker(h, &program)?;
    let review = h.request()?;
    check_report(&review.body, "edit", "local report", json!(["result.txt"]))?;
    assert_eq!(fs::read(&target)?, b"via host");
    review.calls(&[("delegate_task", json!({
        "description":"read task: review the result", "paths":[], "read_only":true, "outline_step_id":"check"
    }))])?;
    approve_worker(h, &program)?;
    let final_request = h.request()?;
    check_report(&final_request.body, "check", "read only report", json!([]))?;
    final_request.answer()?;
    h.finish(TaskState::Completed)?;

    let mut text = String::new();
    let mut completed = Vec::new();
    for event in &h.events {
        match event {
            Payload::TextDelta { text: part } => text.push_str(part),
            Payload::PlanUpdated {
                step_id,
                state: StepState::Completed,
                ..
            } => completed.push(step_id.as_str()),
            _ => {}
        }
    }
    assert_eq!(text, "done");
    assert_eq!(completed, ["edit", "check"]);
    assert_eq!(fs::read(target)?, b"via host");
    let db = h.history()?;
    assert_eq!(db.session_snapshots(&h.session)?.0.len(), 1);
    let rows = db.usage_page(UsageScope::Session(&h.session), None, 10)?;
    let routes: Vec<_> = rows
        .iter()
        .rev()
        .map(|row| {
            let u = &row.usage;
            (
                &u.role,
                u.provider.as_str(),
                u.model.as_str(),
                u.cost.is_some(),
            )
        })
        .collect();
    let api = (&ModelRole::Planner, "eval", MODEL, true);
    let cli = (&ModelRole::Executor, "local-cli", WORKER, false);
    assert_eq!(routes, [api, api, cli, cli, api, cli, api]);
    Ok(())
}
