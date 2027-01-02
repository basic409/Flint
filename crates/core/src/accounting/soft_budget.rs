//! Advisory limits use settled USD amounts, never the reservation or a quote.
use super::{ExactSum, MAX_EXACT_SCALE, ledger_amount};
use flint_protocol::{BudgetConfig, Confidence, CostSnapshot};
use flint_storage::HistoryError;
use rusqlite::{Connection, OpenFlags, params};
use std::{path::Path, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub struct SpendWatermark {
    pub limit_micros: u64,
    /// None means no priced requests. A genuinely free request is Some("0").
    pub known_usd: Option<String>,
    pub has_unknown: bool,
    pub reached: bool,
}

impl SpendWatermark {
    pub fn limit_usd(&self) -> String {
        rust_decimal::Decimal::from_i128_with_scale(self.limit_micros.into(), 6)
            .normalize()
            .to_string()
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct BudgetWatermarks {
    pub session: Option<SpendWatermark>,
    pub workspace_day: Option<SpendWatermark>,
}

#[derive(Default)]
struct Spend {
    priced: ExactSum,
    unknown: bool,
}

fn usd(cost: &CostSnapshot) -> Option<&str> {
    if cost.confidence == Confidence::Unknown {
        return None;
    }
    if cost.display_currency == "USD"
        && let Some(amount) = &cost.display_cost
    {
        return Some(amount);
    }
    if cost.currency == "USD" {
        return cost.original_cost.as_deref();
    }
    None
}

impl Spend {
    fn include(&mut self, cost: Option<&CostSnapshot>) -> Result<(), HistoryError> {
        let Some(amount) = cost.and_then(usd) else {
            self.unknown = true;
            return Ok(());
        };
        ledger_amount(amount)
            .and_then(|value| self.priced.add(value))
            .map_err(|_| HistoryError::Invalid("invalid USD charge"))
    }

    fn finish(self, limit_micros: u64) -> SpendWatermark {
        // Compare the exact sum before rounding for display. Unknown charges
        // can never make the known lower bound cross a threshold.
        let whole = u128::from(limit_micros / 1_000_000);
        let fraction = u128::from(limit_micros % 1_000_000) * 10_u128.pow(MAX_EXACT_SCALE - 6);
        SpendWatermark {
            limit_micros,
            known_usd: (self.priced.count > 0).then(|| self.priced.amount()),
            has_unknown: self.unknown,
            reached: self.priced.count > 0
                && (self.priced.whole, self.priced.fraction) >= (whole, fraction),
        }
    }
}

impl BudgetWatermarks {
    /// Read both scopes in one WAL snapshot. History::budget_summary covers
    /// the entire installation. The daily limit here belongs only to chats
    /// bound to this workspace, including archived chats. Use the original
    /// request timestamp even when a cumulative snapshot is updated later.
    pub fn read(store: &Path, session: &str, config: BudgetConfig) -> Result<Self, HistoryError> {
        let session_limit = config.session_budget_usd_micros.filter(|n| *n > 0);
        let daily_limit = config.daily_budget_usd_micros.filter(|n| *n > 0);
        if session_limit.is_none() && daily_limit.is_none() {
            return Ok(Self::default());
        }
        let db = Connection::open_with_flags(
            store.join("history.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.busy_timeout(Duration::ZERO)?;
        let mut query = db.prepare(
            "WITH day(start_ms) AS (SELECT unixepoch('now','start of day')*1000),
             workspace AS (SELECT workspace_id FROM desktop_sessions
                           WHERE 'chat-' || id = ?1 AND workspace_id IS NOT NULL)
             SELECT 0, request_id, json_extract(snapshot_json,'$.request_id'),
                    json_extract(snapshot_json,'$.cost')
             FROM usage_snapshots WHERE ?2 AND session_id = ?1
             UNION ALL
             SELECT 1, request_id, json_extract(snapshot_json,'$.request_id'),
                    json_extract(snapshot_json,'$.cost')
             FROM day CROSS JOIN usage_snapshots
             WHERE ?3 AND recorded_at_ms >= start_ms AND recorded_at_ms < start_ms + 86400000
               AND session_id IN (SELECT 'chat-' || id FROM desktop_sessions
                                  WHERE workspace_id = (SELECT workspace_id FROM workspace))",
        )?;
        let mut rows = query.query(params![
            session,
            session_limit.is_some(),
            daily_limit.is_some()
        ])?;
        let mut current = Spend::default();
        let mut daily = Spend::default();
        while let Some(row) = rows.next()? {
            if row.get_ref(1)? != row.get_ref(2)? {
                return Err(HistoryError::UsageIdentity);
            }
            let cost = row
                .get_ref(3)?
                .as_str_or_null()
                .map_err(|_| HistoryError::Invalid("invalid cost snapshot"))?
                .map(serde_json::from_str)
                .transpose()
                .map_err(|_| HistoryError::Invalid("invalid cost snapshot"))?;
            let scope = if row.get::<_, bool>(0)? {
                &mut daily
            } else {
                &mut current
            };
            scope.include(cost.as_ref())?;
        }
        Ok(Self {
            session: session_limit.map(|limit| current.finish(limit)),
            workspace_day: daily_limit.map(|limit| daily.finish(limit)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flint_protocol::Usage;
    use flint_storage::History;
    use serde_json::json;

    type Test = Result<(), Box<dyn std::error::Error>>;

    fn usage(id: &str, amount: Option<&str>) -> serde_json::Result<Usage> {
        serde_json::from_value(json!({
            "request_id":id,"provider":"local","model":"m","role":"Executor",
            "confidence":"Reported","input_tokens":1,
            "cost":amount.map(|value| json!({"confidence":"Estimated","source":"test","price_version":"1",
                "currency":"USD","display_currency":"USD","exchange_rate":"1","multiplier":"1",
                "original_cost":value,"display_cost":value}))
        }))
    }

    #[test]
    fn exact_threshold_distinguishes_unknown_foreign_and_free() -> Test {
        let mut spend = Spend::default();
        spend.include(None)?;
        let mut cost = usage("x", Some("3"))?.cost.ok_or("fixture")?;
        cost.confidence = Confidence::Unknown;
        spend.include(Some(&cost))?;
        cost.confidence = Confidence::Reported;
        cost.currency = "EUR".into();
        cost.display_currency = "EUR".into();
        spend.include(Some(&cost))?;
        assert_eq!(
            spend.finish(1),
            SpendWatermark {
                limit_micros: 1,
                known_usd: None,
                has_unknown: true,
                reached: false,
            }
        );
        let mut free = Spend::default();
        free.include(usage("free", Some("0"))?.cost.as_ref())?;
        assert_eq!(free.finish(1).known_usd.as_deref(), Some("0"));
        for (tail, reached) in [
            ("0.0000005999999999999999999999", false),
            ("0.0000006", true),
        ] {
            let mut spend = Spend::default();
            spend.include(usage("a", Some("0.0000004"))?.cost.as_ref())?;
            spend.include(usage("b", Some(tail))?.cost.as_ref())?;
            assert_eq!(spend.finish(1).reached, reached);
        }
        Ok(())
    }

    #[test]
    fn malformed_charges_cannot_round_up_to_one_microdollar() -> Test {
        for amount in ["0.00000099999999999999999999999", "0.000_001", "+1", "-1"] {
            let mut spend = Spend::default();
            assert!(
                spend
                    .include(usage("bad", Some(amount))?.cost.as_ref())
                    .is_err()
            );
            assert!(!spend.finish(1).reached);
        }
        Ok(())
    }

    #[test]
    fn unpriced_workspace_and_session_have_no_known_subtotal() -> Test {
        let dir = tempfile::tempdir()?;
        let mut db = History::open(dir.path())?;
        db.init_desktop()?;
        let workspace = db.add_workspace("project", "project")?.workspace_id;
        let session = db.create_chat_in(Some(workspace))?.session_id;
        let tx = db.begin()?;
        tx.add_turn(&session, 1, "q", "a")?;
        tx.upsert_usage(&session, "task", 1, &usage("unlisted", None)?)?;
        tx.commit()?;
        let limits = BudgetConfig {
            session_budget_usd_micros: Some(1),
            daily_budget_usd_micros: Some(1),
            ..Default::default()
        };
        let levels = BudgetWatermarks::read(dir.path(), &session, limits)?;
        for scope in [levels.session, levels.workspace_day] {
            let level = scope.ok_or("missing scope")?;
            assert!(level.has_unknown && !level.reached);
            assert_eq!(level.known_usd, None);
        }
        Ok(())
    }

    #[test]
    fn daily_scope_excludes_other_workspaces_and_uses_first_request_utc_day() -> Test {
        let dir = tempfile::tempdir()?;
        let mut db = History::open(dir.path())?;
        db.init_desktop()?;
        let a = db.add_workspace("a", "a")?.workspace_id;
        let b = db.add_workspace("b", "b")?.workspace_id;
        let active = db.create_chat_in(Some(a))?.session_id;
        let sibling = db.create_chat_in(Some(a))?.session_id;
        let other = db.create_chat_in(Some(b))?.session_id;
        let tx = db.begin()?;
        for session in [&active, &sibling, &other] {
            tx.add_turn(session, 1, "q", "a")?;
        }
        for (session, id, amount) in [
            (&active, "prior", Some("5")),
            (&active, "unknown", None),
            (&sibling, "midnight", Some("1")),
            (&sibling, "tomorrow", Some("7")),
            (&other, "external", Some("12")),
        ] {
            tx.upsert_usage(session, "task", 1, &usage(id, amount)?)?;
        }
        tx.commit()?;
        let sql = Connection::open(dir.path().join("history.sqlite3"))?;
        sql.execute_batch(
            "UPDATE usage_snapshots SET recorded_at_ms =
            unixepoch('now','start of day')*1000 +
            CASE request_id WHEN 'prior' THEN -1 WHEN 'tomorrow' THEN 86400000 ELSE 0 END",
        )?;
        let tx = db.begin()?;
        let mut cumulative = usage("midnight", Some("2"))?;
        cumulative.input_tokens = Some(2);
        tx.upsert_usage(&sibling, "task", 1, &cumulative)?;
        tx.commit()?;
        let limits = BudgetConfig {
            session_budget_usd_micros: Some(5_000_000),
            daily_budget_usd_micros: Some(2_000_001),
            ..Default::default()
        };
        let levels = BudgetWatermarks::read(dir.path(), &active, limits)?;
        let session = levels.session.ok_or("session")?;
        assert!(session.reached && session.has_unknown);
        assert_eq!(session.known_usd.as_deref(), Some("5"));
        let daily = levels.workspace_day.ok_or("workspace")?;
        assert!(!daily.reached && daily.has_unknown);
        assert_eq!(daily.known_usd.as_deref(), Some("2"));
        Ok(())
    }
}
