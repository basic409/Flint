//! Per-turn detection only. A matching request never reuses an earlier result
//! or an approval. The next call is either dispatched normally or stopped.
use flint_core::{ByokError, ModelCall};

const LIMIT: u8 = 3;
pub(super) const CORRECTION: &str = "\nRepeated tool call without progress. Do not repeat the same call. Inspect the failure, change the arguments or approach, or explain the blocker. Do not bypass permissions.";

#[derive(Default)]
pub(crate) struct LoopGuard {
    previous: Option<(blake3::Hash, Outcome)>,
    count: u8,
    pub(super) blocked: bool,
}

#[derive(PartialEq)]
enum Outcome {
    Failed,
    Read(blake3::Hash),
}

impl LoopGuard {
    pub(super) fn check(&mut self, call: &ModelCall) -> Result<blake3::Hash, ByokError> {
        // JSON parsing removes syntactic whitespace and serde_json's default
        // sorted maps normalize nested object keys. Array and string order matter.
        // Exclude the provider's ephemeral call ID.
        let mut hash = blake3::Hasher::new();
        serde_json::to_writer(&mut hash, &(&call.name, &call.arguments))
            .map_err(|_| ByokError::InvalidField("tool arguments".into()))?;
        let key = hash.finalize();
        if self.count >= LIMIT && self.previous.as_ref().is_some_and(|(last, _)| *last == key) {
            self.blocked = true;
            return Err(ByokError::BudgetExceeded);
        }
        Ok(key)
    }

    /// Only compare successful results for inspection tools. A successful
    /// effect may make progress even when it always returns the same receipt.
    pub(super) fn observe(
        &mut self,
        key: blake3::Hash,
        name: &str,
        ok: bool,
        output: &str,
    ) -> bool {
        let outcome = if !ok {
            Outcome::Failed
        } else if matches!(
            name,
            "read_file"
                | "read_lines"
                | "glob"
                | "grep"
                | "list_dir"
                | "git_read"
                | "git_diff_stat"
                | "symbol_outline"
                | "windows_shell"
        ) {
            Outcome::Read(blake3::hash(output.as_bytes()))
        } else {
            *self = Self::default();
            return false;
        };
        let current = (key, outcome);
        self.count = if self.previous.as_ref() == Some(&current) {
            self.count.saturating_add(1)
        } else {
            1
        };
        self.previous = Some(current);
        self.count == LIMIT
    }
}
