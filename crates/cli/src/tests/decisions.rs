//! Exercise the two frames independently of Git transport and the system daemon.
use super::*;

fn push_review() -> Value {
    json!({
        "type":"GitApproval", "request_id":"review-1", "operation":"git_push",
        "target":"https://example.invalid/team/demo", "arguments":["origin","main","next","","a".repeat(40)],
        "impact":"发布提交", "risk":"远端可见", "expires_at_ms":u64::MAX.to_string(),
        "commits":[{"hash":"a".repeat(40),"subject":"本轮修改"}]
    })
}

fn push_action(decision: Option<&str>) -> (Command, bool) {
    let mut args = vec!["git", "push", "1", "origin", "main", "next"];
    args.extend(decision);
    let Some(Action::Review { proposal, approve }) = parse(&args) else {
        panic!("missing push proposal")
    };
    (proposal, approve)
}

#[test]
fn push_preview_sends_one_decision_and_only_explicit_approval_accepts_a_result() -> Result<()> {
    for (flag, grant) in [
        (None, false),
        (Some("--deny"), false),
        (Some("--approve"), true),
    ] {
        let (proposal, approve) = push_action(flag);
        let mut pending = Some(serde_json::from_value(push_review())?);
        let mut resolved = false;
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = review::run(
            |request| {
                if let Some(prompt) = pending.take() {
                    assert!(matches!(request, Command::GitPush { .. }));
                    return Ok(prompt);
                }
                assert!(!resolved);
                resolved = true;
                assert!(
                    matches!(request, Command::ResolveGit { request_id, approved }
                if request_id == "review-1" && *approved == grant)
                );
                Ok(if grant {
                    Reply::GitResult {
                        operation: "git_push".into(),
                        head: "a".repeat(40),
                        compare_url: None,
                    }
                } else {
                    Reply::Accepted {}
                })
            },
            proposal,
            approve,
            &mut out,
            &mut err,
        )?;
        assert!(resolved);
        assert_eq!(
            serde_json::from_slice::<Value>(err.split(|b| *b == b'\n').next().expect("frame"))?,
            push_review()
        );
        if grant {
            assert_eq!(status, ExitCode::SUCCESS);
            assert_eq!(
                serde_json::from_slice::<Value>(&out)?["operation"],
                "git_push"
            );
        } else {
            assert_eq!(status, ExitCode::FAILURE);
            assert!(out.is_empty());
        }
    }
    Ok(())
}

pub(super) struct FailedDisclosure;

impl Write for FailedDisclosure {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn mismatched_expired_or_unreportable_proposals_send_a_denial_even_with_approval() -> Result<()> {
    let mut wrong = push_review();
    wrong["arguments"][2] = json!("other");
    let mut expired = push_review();
    expired["expires_at_ms"] = json!("0");
    let mut incomplete = push_review();
    incomplete["commits"] = json!([]);
    for (frame, broken) in [
        (wrong, false),
        (expired, false),
        (incomplete, false),
        (push_review(), true),
    ] {
        let (proposal, approve) = push_action(Some("--approve"));
        let mut prompt = Some(serde_json::from_value(frame)?);
        let mut denied = false;
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut failed = FailedDisclosure;
        let result = review::run(
            |request| {
                if let Some(reply) = prompt.take() {
                    return Ok(reply);
                }
                assert!(!denied);
                denied = matches!(request, Command::ResolveGit { request_id, approved: false } if request_id == "review-1");
                Ok(Reply::Accepted {})
            },
            proposal,
            approve,
            &mut out,
            if broken { &mut failed } else { &mut err },
        );
        assert!(denied && result.is_err() && out.is_empty());
    }
    Ok(())
}

#[test]
fn mcp_scope_or_digest_changes_never_grant_and_a_lost_reply_is_not_retried() -> Result<()> {
    let program = env::current_exe()?;
    for case in ["scope", "digest", "closed"] {
        let Some(Action::Review { proposal, approve }) = parse(&[
            "mcp",
            "register",
            "demo",
            program.to_str().expect("program"),
            "--read-only",
            "--approve",
        ]) else {
            panic!("missing registration")
        };
        let Command::RegisterMcp { server } = &proposal else {
            panic!("unexpected proposal")
        };
        let mut reviewed = server.clone();
        if case == "scope" {
            reviewed.workspace_id = Some(1);
        }
        let mut prompt = Some(Reply::McpApproval {
            request_id: "review-2".into(),
            server: reviewed,
            digest: "a".repeat(if case == "digest" { 63 } else { 64 }),
            risk: "运行本地程序".into(),
            expires_at_ms: WireU64(u64::MAX),
        });
        let mut count = 0;
        let mut out = Vec::new();
        let error = review::run(
            |request| {
                count += 1;
                if let Some(reply) = prompt.take() {
                    assert!(matches!(request, Command::RegisterMcp { .. }));
                    return Ok(reply);
                }
                assert!(
                    matches!(request, Command::ResolveMcp { request_id, approved }
                if request_id == "review-2" && *approved == (case == "closed"))
                );
                if case == "closed" {
                    return Err(LocalIpcError::Closed);
                }
                Ok(Reply::Accepted {})
            },
            proposal,
            approve,
            &mut out,
            &mut io::sink(),
        )
        .expect_err("must fail closed");
        assert_eq!(count, 2);
        assert!(out.is_empty());
        if case == "closed" {
            assert!(error.to_string().contains("勿重复提交"));
        }
    }
    Ok(())
}

#[test]
fn hidden_details_and_inconsistent_commit_lists_never_authorize_delivery() -> Result<()> {
    for (field, value) in [
        ("target", json!("file://example.invalid/team/demo")),
        ("target", json!("https://example.invalid/team/demo?extra")),
        ("risk", json!("可见\u{202e}隐藏")),
        ("impact", json!(concat!("priv", "ate key"))),
        (
            "commits",
            json!([{"hash":"b".repeat(40),"subject":"other"}]),
        ),
        (
            "arguments",
            json!(["origin", "main", "next", "invalid", "a".repeat(40)]),
        ),
        (
            "commits",
            json!([{"hash":"a".repeat(40),"subject":"ok"},{"hash":"","subject":"unknown"}]),
        ),
    ] {
        let mut frame = push_review();
        frame[field] = value;
        let mut pending = Some(serde_json::from_value(frame)?);
        let (proposal, approve) = push_action(Some("--approve"));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut resolutions = Vec::new();
        let result = review::run(
            |command| {
                if let Some(prompt) = pending.take() {
                    return Ok(prompt);
                }
                let Command::ResolveGit { approved, .. } = command else {
                    panic!("unexpected command")
                };
                resolutions.push(*approved);
                Ok(Reply::Accepted {})
            },
            proposal,
            approve,
            &mut out,
            &mut err,
        );
        assert_eq!(resolutions, [false], "invalid {field}");
        assert!(result.is_err() && out.is_empty());
        assert!(!std::str::from_utf8(&err)?.contains(concat!("priv", "ate key")));
    }
    Ok(())
}

#[test]
fn mismatched_delivery_receipt_never_prints_success_or_retries() -> Result<()> {
    let (proposal, approve) = push_action(Some("--approve"));
    let mut pending = Some(serde_json::from_value(push_review())?);
    let mut out = Vec::new();
    let mut calls = 0;
    let result = review::run(
        |command| {
            calls += 1;
            if let Some(prompt) = pending.take() {
                return Ok(prompt);
            }
            assert!(matches!(
                command,
                Command::ResolveGit { approved: true, .. }
            ));
            Ok(Reply::GitResult {
                operation: "git_push".into(),
                head: "b".repeat(40),
                compare_url: None,
            })
        },
        proposal,
        approve,
        &mut out,
        &mut io::sink(),
    );
    assert!(result.is_err() && out.is_empty());
    assert_eq!(calls, 2);
    Ok(())
}
