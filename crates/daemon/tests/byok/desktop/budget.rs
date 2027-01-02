use super::*;
use flint_protocol::{BudgetConfig, BudgetSummary, Usage};
use flint_storage::History;
use serde_json::json;

fn summary(
    client: &mut LocalHistoryClient,
    id: Option<&str>,
) -> Result<BudgetSummary, LocalIpcError> {
    let Reply::BudgetSummary {
        session_id,
        summary,
    } = client.command(&Command::GetBudgetSummary {
        session_id: id.map(str::to_owned),
    })?
    else {
        panic!("budget reply")
    };
    assert_eq!(session_id.as_deref(), id);
    Ok(summary)
}

#[test]
fn budget_persists_and_counts_each_request_once_with_independent_utc_scopes() -> Test {
    let temp = tempfile::tempdir()?;
    let store = temp.path().join("store");
    let _private = private_fs::PrivateDir::ensure(&store)?;
    let mut db = History::open(&store)?;
    db.init_desktop()?;
    let budget = BudgetConfig {
        context_warn_percent: 70,
        session_budget_usd_micros: Some(1_250_000),
        daily_budget_usd_micros: Some(u64::MAX),
        confirm_before_over_budget: false,
    };
    for _ in 0..3 {
        db.create_chat_in(None)?;
    }
    let tx = db.begin()?;
    for session in ["chat-1", "chat-2", "chat-3"] {
        tx.add_turn(session, 1, "question", "answer")?;
    }
    for (session, id, amount) in [
        ("chat-1", "before", Some("2")),
        ("chat-1", "midnight", Some("0.0000004")),
        ("chat-1", "last", Some("0.0000004")),
        ("chat-2", "priced", Some("3.25")),
        ("chat-2", "unknown", None),
        ("chat-3", "free", Some("0")),
        ("chat-2", "tomorrow", Some("1.10")),
    ] {
        let mut usage: Usage = serde_json::from_value(json!({
            "request_id":id,"provider":"p","model":"m","role":"Executor",
            "confidence":"Reported","output_tokens":1,
            "cost":amount.map(|value| json!({"confidence":"Estimated","source":"test","price_version":"1",
                "currency":"USD","display_currency":"USD","exchange_rate":"1","multiplier":"1",
                "original_cost":value,"display_cost":value}))
        }))?;
        if id == "priced" {
            usage.cost.as_mut().expect("cost").display_cost = Some("1".into());
            tx.upsert_usage(session, "task", 1, &usage)?;
            usage.output_tokens = Some(2);
            usage.cost.as_mut().expect("cost").display_cost = Some("3.25".into());
        }
        tx.upsert_usage(session, "task", 1, &usage)?;
    }
    tx.commit()?;
    drop(db);
    let sql = rusqlite::Connection::open(store.join("history.sqlite3"))?;
    sql.execute_batch(
        "UPDATE usage_snapshots SET recorded_at_ms=unixepoch('now','start of day')*1000+
            CASE request_id WHEN 'before' THEN -1 WHEN 'midnight' THEN 0
            WHEN 'last' THEN 86399999 WHEN 'tomorrow' THEN 86400000 ELSE 1 END;",
    )?;
    drop(sql);
    for restart in [false, true] {
        let server = LocalHistoryServer::desktop(&store)?;
        let mut client = LocalHistoryClient::connect(server.endpoint())?;
        let Reply::Sessions { settings, .. } = client.command(&Command::Sessions {
            before: None,
            archived: None,
        })?
        else {
            panic!("catalog")
        };
        assert_eq!(
            settings.budget,
            if restart {
                budget
            } else {
                BudgetConfig::default()
            }
        );
        for _ in 0..2 {
            let Reply::Settings { settings } =
                client.command(&Command::SetBudgetConfig { budget })?
            else {
                panic!("settings")
            };
            assert_eq!(settings.budget, budget);
        }
        for invalid in [
            BudgetConfig {
                context_warn_percent: 101,
                ..budget
            },
            BudgetConfig {
                daily_budget_usd_micros: Some(0),
                ..budget
            },
        ] {
            assert!(matches!(
                client.command(&Command::SetBudgetConfig { budget: invalid }),
                Err(LocalIpcError::Backend(BackendError::Rejected { .. }))
            ));
        }
        assert!(summary(&mut client, Some("chat-4")).is_err());
        let daily = summary(&mut client, None)?;
        assert_eq!(daily.daily_usd_micros, WireU64(3_250_001));
        assert!(daily.daily_has_unknown_cost);
        assert_eq!(daily.session_usd_micros, WireU64(0));
        assert!(!daily.session_has_unknown_cost);
        for (id, micros, unknown) in [
            ("chat-1", 2_000_001, false),
            ("chat-2", 4_350_000, true),
            ("chat-3", 0, false),
        ] {
            assert_eq!(
                summary(&mut client, Some(id))?,
                BudgetSummary {
                    session_usd_micros: WireU64(micros),
                    session_has_unknown_cost: unknown,
                    ..daily
                }
            );
        }
        drop(client);
        server.shutdown()?;
    }
    Ok(())
}
