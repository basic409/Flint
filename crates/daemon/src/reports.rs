//! Narrow read-only access for local CLI reports, even without a running daemon.
use crate::{History, HistoryError, LocalHistoryClient, LocalHistoryEndpoint, LocalIpcError};
use flint_core::ChargeGroups;
use flint_protocol::{AskState, ChatSession, HistoryQuery, UsageAmounts};
use flint_storage::UsageStatistics;
use serde::{Deserialize, Serialize};

// Keep the preview independent of the full transcript, tool bodies, diffs,
// workspace paths and provider settings returned by desktop commands.
#[derive(Serialize, Deserialize)]
pub struct ReportPage<T> {
    pub items: Vec<T>,
    pub next_before: Option<u32>,
}

#[derive(Serialize, Deserialize)]
pub struct ReportTurn {
    pub number: u32,
    pub state: Option<AskState>,
    pub user: String,
    pub assistant: String,
    pub artifacts: usize,
}

#[derive(Serialize, Deserialize)]
pub struct ReportChange {
    pub number: u32,
    pub path: String,
    pub undone: bool,
}

// CLI-only reads use the same bounded, current-user IPC channel. Keep them
// separate from the generated desktop command and export format contracts.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub(crate) enum ReportQuery {
    Doctor {},
    SessionCatalog {
        before: Option<u32>,
        archived: bool,
        workspace: Option<u32>,
    },
    SessionTurns {
        query: HistoryQuery,
    },
    SessionChanges {
        session_id: String,
        before: Option<u32>,
    },
    ExportWithThinking {
        session_id: String,
        cursor: Option<(u32, u32)>,
    },
}

impl LocalHistoryClient {
    fn report<T: serde::de::DeserializeOwned>(
        &mut self,
        query: ReportQuery,
    ) -> Result<T, LocalIpcError> {
        let request = serde_json::to_vec(&query).map_err(|_| LocalIpcError::InvalidFrame)?;
        serde_json::from_slice(&self.query(&request)?).map_err(|_| LocalIpcError::InvalidFrame)
    }

    pub fn report_version(&mut self) -> Result<String, LocalIpcError> {
        self.report(ReportQuery::Doctor {})
    }

    pub fn report_sessions(
        &mut self,
        before: Option<u32>,
        archived: bool,
        workspace: Option<u32>,
    ) -> Result<ReportPage<ChatSession>, LocalIpcError> {
        self.report(ReportQuery::SessionCatalog {
            before,
            archived,
            workspace,
        })
    }

    pub fn report_turns(
        &mut self,
        query: &HistoryQuery,
    ) -> Result<ReportPage<ReportTurn>, LocalIpcError> {
        let (id, page): (String, ReportPage<ReportTurn>) =
            self.report(ReportQuery::SessionTurns {
                query: HistoryQuery {
                    session_id: query.session_id.clone(),
                    before: query.before,
                    limit: query.limit,
                },
            })?;
        if id != query.session_id || page.items.len() > query.limit as usize {
            return Err(LocalIpcError::InvalidFrame);
        }
        Ok(page)
    }

    pub fn report_changes(
        &mut self,
        session_id: &str,
        before: Option<u32>,
    ) -> Result<ReportPage<ReportChange>, LocalIpcError> {
        let (id, page): (String, _) = self.report(ReportQuery::SessionChanges {
            session_id: session_id.into(),
            before,
        })?;
        if id != session_id {
            return Err(LocalIpcError::InvalidFrame);
        }
        Ok(page)
    }

    pub fn export_with_thinking(
        &mut self,
        session_id: &str,
        cursor: Option<(u32, u32)>,
    ) -> Result<flint_protocol::DesktopReply, LocalIpcError> {
        self.report(ReportQuery::ExportWithThinking {
            session_id: session_id.into(),
            cursor,
        })
    }
}

pub struct LocalReport(History);

impl LocalReport {
    pub fn open(endpoint: &LocalHistoryEndpoint) -> Result<Self, HistoryError> {
        let root = endpoint
            .store_directory()
            .ok_or(HistoryError::Invalid("no local store"))?;
        History::report_reader(root).map(Self)
    }

    pub fn schema_version(&self) -> u32 {
        self.0.schema_version()
    }

    /// Never access the credential store or return user-supplied config strings.
    pub fn catalog_counts(&self) -> Result<(usize, usize, usize), HistoryError> {
        let settings = self.0.desktop_settings()?;
        Ok((
            settings.providers.len(),
            settings.models.len(),
            self.0.mcp_servers()?.len(),
        ))
    }

    pub fn usage(
        &self,
        window_ms: Option<std::ops::RangeInclusive<u64>>,
    ) -> Result<(UsageStatistics, UsageAmounts), HistoryError> {
        let mut original = ChargeGroups::default();
        let stats = self.0.usage_statistics_with(window_ms, |usage| {
            let charge = usage.cost.as_ref().and_then(|cost| {
                Some((
                    &cost.confidence,
                    cost.currency.as_str(),
                    cost.original_cost.as_deref()?,
                ))
            });
            original
                .include(charge)
                .map_err(|_| HistoryError::Invalid("invalid usage amount"))
        })?;
        Ok((stats, original.finish()))
    }
}
