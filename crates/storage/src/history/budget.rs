use super::{History, HistoryError, Result};
use flint_protocol::{BudgetSummary, Confidence, CostSnapshot, WireU64};
use rusqlite::{Transaction, params};

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    // Inherited Ask and summary rows need local FK owners, but represent no new spend.
    if !tx.column_exists(None, "usage_snapshots", "inherited")? {
        tx.execute_batch(
            "ALTER TABLE usage_snapshots ADD COLUMN inherited INTEGER NOT NULL DEFAULT 0 CHECK(inherited IN (0,1))",
        )?;
    }
    if !tx.column_exists(None, "usage_snapshots", "recorded_at_ms")? {
        // Legacy turns have one admission timestamp. Unattributed imports
        // remain in session totals, without assigning them to the upgrade day.
        tx.execute_batch(
            "ALTER TABLE usage_snapshots ADD COLUMN recorded_at_ms INTEGER;
             UPDATE usage_snapshots AS u SET recorded_at_ms=(
                SELECT started_at_ms FROM ask_requests a
                WHERE a.session_id=u.session_id AND a.turn_no=u.turn_no
             );",
        )?;
    }
    // An imported ledger may already have timestamps but lack the range index.
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS usage_by_recorded_at ON usage_snapshots(recorded_at_ms)",
    )?;
    Ok(())
}

const INVALID: HistoryError = HistoryError::Invalid("invalid USD amount");

// The accounting ledger preserves up to 28 fractional digits. Carry the
// sub-micro remainder across requests and round only the final scope total.
const SCALE: u128 = 10_u128.pow(22);

#[derive(Default)]
struct Spend {
    micros: u64,
    remainder: u128,
    unknown: bool,
}

impl Spend {
    fn include(&mut self, amount: Option<&str>) -> Result<()> {
        let Some(amount) = amount else {
            self.unknown = true;
            return Ok(());
        };
        let (whole, fraction) = amount.split_once('.').unwrap_or((amount, "0"));
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || !digits(fraction) || fraction.len() > 28 {
            return Err(INVALID);
        }
        // After digit validation, an out-of-range whole part already
        // exceeds the wire limit. Keep scanning for unpriced requests.
        let units = whole.parse::<u64>().unwrap_or(u64::MAX);
        // At most 28 digits plus a remainder smaller than 10^22 fits u128.
        let fractional = fraction.parse::<u128>().map_err(|_| INVALID)?
            * 10_u128.pow(28 - fraction.len() as u32)
            + self.remainder;
        self.remainder = fractional % SCALE;
        self.micros = self
            .micros
            .saturating_add(units.saturating_mul(1_000_000))
            .saturating_add((fractional / SCALE) as u64);
        Ok(())
    }

    fn rounded(&self) -> WireU64 {
        WireU64(
            self.micros
                .saturating_add(u64::from(self.remainder >= SCALE / 2)),
        )
    }
}

fn usd(cost: &CostSnapshot) -> Option<&str> {
    if cost.confidence == Confidence::Unknown {
        return None;
    }
    if cost.display_currency == "USD"
        && let Some(value) = &cost.display_cost
    {
        return Some(value);
    }
    if cost.currency == "USD" {
        return cost.original_cost.as_deref();
    }
    None
}

impl History {
    /// A stamp is comparable only on this connection. data_version sees
    /// commits by other workers, total_changes sees our own, and the UTC
    /// bucket changes even if the store stays idle across midnight.
    pub fn budget_revision(&self) -> Result<(i64, i64, i64)> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT data_version,total_changes(),unixepoch('now','start of day')
             FROM pragma_data_version",
            )?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?)
    }

    pub const BUDGET_SUMMARY_SQL: &'static str =
        concat!(include_str!("budget_summary.sql"), " AND inherited=0");

    /// Freeze midnight once for the whole cursor, including scans crossing
    /// into tomorrow. A cumulative update keeps the first request timestamp.
    pub fn budget_summary(
        &self,
        session: Option<&str>,
        cancelled: impl Fn() -> bool,
    ) -> Result<BudgetSummary> {
        let mut query = match self.db.prepare_cached(Self::BUDGET_SUMMARY_SQL) {
            Err(_)
                if !self
                    .db
                    .column_exists(None, "usage_snapshots", "inherited")? =>
            {
                self.db.prepare_cached(include_str!("budget_summary.sql"))?
            }
            result => result?,
        };
        let mut rows = query.query(params![session])?;
        let mut current = Spend::default();
        let mut today = Spend::default();
        loop {
            let row = rows.next()?;
            if cancelled() {
                return Err(HistoryError::Invalid("cancelled budget query"));
            }
            let Some(row) = row else {
                break;
            };
            if !row.get::<_, bool>(3)? {
                return Err(HistoryError::Invalid("usage request id mismatch"));
            }
            let cost: Option<CostSnapshot> = row
                .get_ref(2)?
                .as_str_or_null()
                .map_err(|_| INVALID)?
                .map(serde_json::from_str)
                .transpose()
                .map_err(|_| INVALID)?;
            let amount = cost.as_ref().and_then(usd);
            if row.get(0)? {
                current.include(amount)?;
            }
            if row.get(1)? {
                today.include(amount)?;
            }
        }
        Ok(BudgetSummary {
            session_usd_micros: current.rounded(),
            daily_usd_micros: today.rounded(),
            session_has_unknown_cost: current.unknown,
            daily_has_unknown_cost: today.unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AskOutcome;
    use flint_protocol::Usage;

    fn priced(id: &str, amount: &str) -> Usage {
        serde_json::from_value(serde_json::json!({
            "request_id":id, "provider":"local", "model":"model",
            "role":"Executor", "confidence":"Reported",
            "cost":{"confidence":"Estimated","source":"test","price_version":"1",
                "currency":"USD","display_currency":"USD","exchange_rate":"1","multiplier":"1",
                "original_cost":amount,"display_cost":amount}
        }))
        .expect("priced usage")
    }

    #[test]
    fn empty_free_unpriced_and_saturated_scopes_stay_distinct() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = History::open(dir.path())?;
        let empty = BudgetSummary {
            daily_usd_micros: WireU64(0),
            session_usd_micros: WireU64(0),
            daily_has_unknown_cost: false,
            session_has_unknown_cost: false,
        };
        assert_eq!(db.budget_summary(None, || false)?, empty);
        assert!(db.budget_summary(None, || true).is_err());
        let batch = db.begin()?;
        batch.add_turn("free", 1, "q", "a")?;
        batch.upsert_usage("free", "t", 1, &priced("free", "0"))?;
        batch.commit()?;
        assert_eq!(db.budget_summary(Some("free"), || false)?, empty);

        let batch = db.begin()?;
        batch.add_turn("partial", 1, "q", "a")?;
        let mut unknown = priced("unknown", "999");
        unknown.cost.as_mut().expect("cost").confidence = Confidence::Unknown;
        batch.upsert_usage("partial", "t", 1, &unknown)?;
        let mut foreign = priced("foreign", "999");
        let cost = foreign.cost.as_mut().expect("cost");
        cost.currency = "EUR".into();
        cost.display_currency = "EUR".into();
        batch.upsert_usage("partial", "t", 1, &foreign)?;
        batch.commit()?;
        assert_eq!(
            db.budget_summary(Some("partial"), || false)?,
            BudgetSummary {
                daily_has_unknown_cost: true,
                session_has_unknown_cost: true,
                ..empty
            }
        );

        let batch = db.begin()?;
        batch.add_turn("large", 1, "q", "a")?;
        batch.upsert_usage("large", "t", 1, &priced("max", "18446744073709.5516155"))?;
        batch.commit()?;
        let saturated = BudgetSummary {
            daily_usd_micros: WireU64(u64::MAX),
            daily_has_unknown_cost: true,
            ..empty
        };
        assert_eq!(
            db.budget_summary(Some("large"), || false)?,
            BudgetSummary {
                session_usd_micros: WireU64(u64::MAX),
                ..saturated
            }
        );
        let batch = db.begin()?;
        batch.upsert_usage("large", "t", 1, &priced("carry", "0.000001"))?;
        batch.upsert_usage("large", "t", 1, &priced("huge", "18446744073709551616"))?;
        batch.commit()?;
        assert_eq!(db.budget_summary(Some("free"), || false)?, saturated);
        Ok(())
    }

    #[test]
    fn many_sub_micro_charges_round_once_and_updates_keep_the_admission_day() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = History::open(dir.path())?;
        let batch = db.begin()?;
        batch.add_turn("s", 1, "q", "a")?;
        for i in 0..10_000 {
            batch.upsert_usage("s", "t", 1, &priced(&format!("r{i}"), "0.00000000015"))?;
        }
        batch.commit()?;
        let totals = db.budget_summary(Some("s"), || false)?;
        assert_eq!(totals.daily_usd_micros, WireU64(2));
        assert_eq!(totals.session_usd_micros, WireU64(2));
        db.db.execute(
            "UPDATE usage_snapshots SET recorded_at_ms=unixepoch('now','start of day')*1000-1
             WHERE request_id='r0'",
            [],
        )?;
        let batch = db.begin()?;
        batch.upsert_usage("s", "t", 1, &priced("r0", "1"))?;
        batch.commit()?;
        let totals = db.budget_summary(Some("s"), || false)?;
        assert_eq!(totals.daily_usd_micros, WireU64(1));
        assert_eq!(totals.session_usd_micros, WireU64(1_000_001));
        Ok(())
    }

    #[test]
    fn upgrade_recovers_admission_time_and_leaves_undated_imports_unassigned() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = History::open(dir.path())?;
        let mut usage: Usage = serde_json::from_value(serde_json::json!({
            "request_id":"old", "provider":"local", "model":"model",
            "role":"Executor", "confidence":"Unknown"
        }))
        .expect("usage");
        db.start_ask("s", "t", 1, "question", &usage, 100)?
            .finish(AskOutcome::Answered("answer"), 200)?;
        usage.request_id = "undated".into();
        let batch = db.begin()?;
        batch.add_turn("import", 1, "old", "")?;
        batch.upsert_usage("import", "t", 1, &usage)?;
        batch.commit()?;
        db.db.execute_batch(
            "DROP INDEX usage_by_recorded_at;
             ALTER TABLE usage_snapshots DROP COLUMN recorded_at_ms;",
        )?;
        drop(db);
        for _ in 0..2 {
            let db = History::open(dir.path())?;
            let admitted: i64 = db.db.query_row(
                "SELECT recorded_at_ms FROM usage_snapshots WHERE request_id='old'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(admitted, 100);
            let totals = db.budget_summary(Some("import"), || false)?;
            assert!(totals.session_has_unknown_cost);
            assert!(!totals.daily_has_unknown_cost);
            assert!(db.budget_summary(Some("s"), || true).is_err());
        }
        Ok(())
    }
}
