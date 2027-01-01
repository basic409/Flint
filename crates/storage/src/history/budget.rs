use super::{History, HistoryError, Result};
use flint_protocol::{BudgetSummary, Confidence, CostSnapshot, WireU64};
use rusqlite::{Transaction, params};

pub(super) fn migrate(tx: &Transaction<'_>) -> Result<()> {
    if !tx.column_exists(None, "usage_snapshots", "recorded_at_ms")? {
        // Legacy turns have one admission timestamp. Unattributed imports
        // remain in session totals, without assigning them to the upgrade day.
        tx.execute_batch(
            "ALTER TABLE usage_snapshots ADD COLUMN recorded_at_ms INTEGER;
             UPDATE usage_snapshots AS u SET recorded_at_ms=(
                SELECT started_at_ms FROM ask_requests a
                WHERE a.session_id=u.session_id AND a.turn_no=u.turn_no
             );
             CREATE INDEX usage_by_recorded_at ON usage_snapshots(recorded_at_ms);",
        )?;
    }
    Ok(())
}

const INVALID: HistoryError = HistoryError::Invalid("invalid USD amount");
const OVERFLOW: HistoryError = HistoryError::Invalid("USD aggregate overflow");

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
        let units = whole.parse::<u64>().map_err(|_| OVERFLOW)?;
        let fractional = fraction.parse::<u128>().map_err(|_| INVALID)?
            * 10_u128.pow(28 - fraction.len() as u32)
            + self.remainder;
        self.remainder = fractional % SCALE;
        self.micros = units
            .checked_mul(1_000_000)
            .and_then(|n| n.checked_add((fractional / SCALE) as u64))
            .and_then(|n| n.checked_add(self.micros))
            .ok_or(OVERFLOW)?;
        Ok(())
    }

    fn rounded(&self) -> Result<WireU64> {
        self.micros
            .checked_add(u64::from(self.remainder >= SCALE / 2))
            .map(WireU64)
            .ok_or(OVERFLOW)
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
    /// One SQLite snapshot, using the session and timestamp indexes. `now` is
    /// stable within a statement. A request belongs to its first UTC day even
    /// when a later cumulative update replaces its amount.
    pub fn budget_summary(
        &self,
        session: Option<&str>,
        cancelled: impl Fn() -> bool,
    ) -> Result<BudgetSummary> {
        let mut query = self.db.prepare_cached(
            "SELECT session_id IS ?1,
                    coalesce(recorded_at_ms>=unixepoch('now','start of day')*1000
                        AND recorded_at_ms<unixepoch('now','start of day','+1 day')*1000,0),
                    json_extract(snapshot_json,'$.cost'),
                    request_id IS json_extract(snapshot_json,'$.request_id')
             FROM usage_snapshots
             WHERE session_id=?1 OR
                (recorded_at_ms>=unixepoch('now','start of day')*1000 AND
                 recorded_at_ms<unixepoch('now','start of day','+1 day')*1000)",
        )?;
        let mut rows = query.query(params![session])?;
        let mut current = Spend::default();
        let mut today = Spend::default();
        while let Some(row) = rows.next()? {
            if cancelled() {
                return Err(HistoryError::Invalid("cancelled budget query"));
            }
            if !row.get::<_, bool>(3)? {
                return Err(HistoryError::Invalid("usage request id mismatch"));
            }
            let cost: Option<CostSnapshot> = row
                .get::<_, Option<String>>(2)?
                .as_deref()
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
            session_usd_micros: current.rounded()?,
            daily_usd_micros: today.rounded()?,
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
