//! One attempt budget for a session step, from connection through SSE.
//! Only network waits run on Tokio. Publication stays on the blocking owner.
use super::Meter;
use crate::{ExecutionError, Result};
use flint_core::{
    ByokClient, ByokError, ByokEventStream, CancellationToken, PreparedStep, ProviderEvent,
    ToolRound, retry,
};
use flint_protocol::{Payload, Usage};
use flint_storage::AskWriter;
use tokio::{
    runtime::Runtime,
    sync::watch,
    time::{Instant, timeout_at},
};

pub(super) struct Step<'a, 'w> {
    pub client: &'a ByokClient,
    pub cancellation: &'a CancellationToken,
    pub deadline: Instant,
    pub writer: &'a mut AskWriter<'w>,
    pub notify: &'a watch::Sender<Option<u64>>,
    pub meter: &'a Meter<'a>,
    pub first: bool,
    pub staged: bool,
}

#[derive(Default)]
pub(super) struct Completion {
    pub text: String,
    pub held: bool,
    pub round: Option<ToolRound>,
    pub usage: Option<Box<Usage>>,
    pub finish_reason: Option<String>,
}

impl Step<'_, '_> {
    fn check(&self) -> Result<()> {
        if self.cancellation.is_cancelled() {
            return Err(ByokError::Cancelled.into());
        }
        if Instant::now() >= self.deadline {
            return Err(ByokError::TimedOut.into());
        }
        Ok(())
    }

    pub fn run(
        self,
        runtime: &Runtime,
        request: PreparedStep<'_>,
        bytes: &mut usize,
    ) -> Result<Completion> {
        self.run_with_plan_detection(runtime, request, bytes, false)
    }

    pub fn run_with_plan_detection(
        mut self,
        runtime: &Runtime,
        request: PreparedStep<'_>,
        bytes: &mut usize,
        detect_plan: bool,
    ) -> Result<Completion> {
        let mut budget = retry::Budget::default();
        loop {
            self.check()?;
            let mut stream = runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(self.deadline) => Err(ByokError::TimedOut),
                    result = request.open_with_budget(self.client, self.cancellation.clone(), &mut budget) => result,
                }
            })?;
            let mut error = match self.consume(runtime, &mut stream, bytes, detect_plan) {
                Err(ExecutionError::Byok(error)) => error,
                result => return result,
            };
            self.check()?;
            let transient = retry::transient(&error);
            if let ByokError::ProviderError { retryable, .. } = &mut error {
                *retryable = transient;
            }
            // Publication can lag decoding (verification, reasoning and tool
            // fragments). A draft is already potentially billable.
            if stream.output_started() {
                return Err(error.into());
            }
            drop(stream);
            runtime
                .block_on(async {
                    timeout_at(self.deadline, budget.wait(error, None, self.cancellation)).await
                })
                .map_err(|_| ByokError::TimedOut)??;
        }
    }

    fn consume(
        &mut self,
        runtime: &Runtime,
        stream: &mut ByokEventStream,
        bytes: &mut usize,
        detect_plan: bool,
    ) -> Result<Completion> {
        let mut output = Completion::default();
        let mut thinking = Vec::new();
        let mut live = false;
        loop {
            self.check()?;
            let event = runtime
                .block_on(async { timeout_at(self.deadline, stream.next_event()).await })
                .map_err(|_| ByokError::TimedOut)??
                .ok_or(ByokError::Incomplete)?;
            if let ProviderEvent::TextDelta(text) | ProviderEvent::ThinkingDelta(text) = &event {
                *bytes = bytes.saturating_add(text.len());
                if *bytes > super::super::MAX_OUTPUT_BYTES {
                    return Err(ByokError::EventBurst.into());
                }
            }
            match event {
                ProviderEvent::Error {
                    code, retryable, ..
                } => {
                    return Err(ByokError::ProviderError { code, retryable }.into());
                }
                ProviderEvent::ThinkingDelta(text) => {
                    // Keep short speculative prefixes out of failed drafts.
                    thinking.push(text);
                    if !live && thinking.len() < 128 {
                        continue;
                    }
                    live = true;
                    self.flush(&mut thinking)?;
                }
                ProviderEvent::TextDelta(text) => {
                    // Hold possible text-form plans from the first byte, even
                    // if the opening fence spans SSE events. Prose stays live.
                    if detect_plan && output.text.is_empty() {
                        output.held = text.trim_start().is_empty()
                            || text.trim_start().starts_with(['{', '`', '~', '\u{feff}']);
                    }
                    output.text.push_str(&text);
                    if !self.staged && !output.held {
                        live = true;
                        self.flush(&mut thinking)?;
                        self.writer.record_delta(&Payload::TextDelta { text })?;
                        self.notify.send_replace(None);
                    }
                }
                ProviderEvent::Usage(mut usage) => {
                    live = true;
                    self.flush(&mut thinking)?;
                    let measurement = self.meter.measure(&mut usage);
                    if self.first {
                        self.writer.record_usage(&usage)?;
                    } else {
                        self.writer.record_step_usage(&usage)?;
                    }
                    self.notify.send_replace(None);
                    measurement?;
                    output.usage = Some(usage);
                }
                ProviderEvent::ToolRound(round) => output.round = Some(round),
                ProviderEvent::Finished { reason } => {
                    self.flush(&mut thinking)?;
                    output.finish_reason = reason;
                    return Ok(output);
                }
            }
        }
    }

    fn flush(&mut self, thinking: &mut Vec<String>) -> Result<()> {
        for text in thinking.drain(..) {
            self.check()?;
            self.writer.record_delta(&Payload::ThinkingDelta { text })?;
            self.notify.send_replace(None);
        }
        Ok(())
    }
}
