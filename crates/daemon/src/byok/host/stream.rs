//! One attempt budget for a session step, from connection through SSE.
//! Only network waits run on Tokio. Publication stays on the blocking owner.
use super::Meter;
use crate::{ExecutionError, Result};
use flint_core::{
    ByokClient, ByokError, CancellationToken, PreparedStep, ProviderEvent, ToolRound, retry,
};
use flint_protocol::{Payload, Usage};
use flint_storage::AskWriter;
use tokio::{
    runtime::Runtime,
    sync::{Notify, watch},
    time::{Instant, timeout_at},
};

pub(super) struct Step<'a, 'w> {
    pub client: &'a ByokClient,
    pub cancellation: &'a CancellationToken,
    pub retry_wake: &'a Notify,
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

    pub fn run<'a>(
        mut self,
        runtime: &Runtime,
        mut request: PreparedStep<'a>,
        prepare: impl Fn() -> std::result::Result<PreparedStep<'a>, ByokError>,
        bytes: &mut usize,
    ) -> Result<Completion> {
        let mut retries = 0;
        loop {
            self.check()?;
            let mut committed = false;
            let mut error = match self.attempt(runtime, request, bytes, &mut committed) {
                Err(ExecutionError::Byok(error)) => error,
                result => return result,
            };
            self.check()?;
            let transient = retry::transient(&error);
            match &mut error {
                ByokError::HttpStatus { retryable, .. }
                | ByokError::ProviderError { retryable, .. } => {
                    *retryable = transient;
                }
                _ => {}
            }
            if committed {
                return Err(error.into());
            }
            let Some(delay) =
                retry::backoff(&error, retries, None, getrandom::u64().unwrap_or_default())
            else {
                return Err(error.into());
            };
            retries += 1;
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    _ = self.retry_wake.notified() => Err(ByokError::Cancelled),
                    _ = tokio::time::sleep_until(self.deadline) => Err(ByokError::TimedOut),
                    _ = tokio::time::sleep(delay) => Ok(()),
                }
            })?;
            self.check()?;
            // open consumes its request. Rebuild from the same immutable chat,
            // transcript, rules and cache decision, without another admission.
            request = prepare()?;
        }
    }

    fn attempt(
        &mut self,
        runtime: &Runtime,
        request: PreparedStep<'_>,
        bytes: &mut usize,
        committed: &mut bool,
    ) -> Result<Completion> {
        let mut stream = runtime
            .block_on(async {
                timeout_at(
                    self.deadline,
                    request.open(self.client, self.cancellation.clone()),
                )
                .await
            })
            .map_err(|_| ByokError::TimedOut)??;
        let mut output = Completion::default();
        let mut thinking = Vec::new();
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
                    // Discard a speculative prefix on replay. Bound the queue
                    // and resume live display for long reasoning streams.
                    thinking.push(text);
                    if !*committed && thinking.len() < 128 {
                        continue;
                    }
                    *committed = true;
                    self.flush(&mut thinking)?;
                }
                ProviderEvent::TextDelta(text) => {
                    output.text.push_str(&text);
                    if !self.staged {
                        *committed = true;
                        self.flush(&mut thinking)?;
                        self.writer.record_delta(&Payload::TextDelta { text })?;
                        self.notify.send_replace(None);
                    }
                }
                ProviderEvent::Usage(mut usage) => {
                    *committed = true;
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
