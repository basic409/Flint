use std::str;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
    pub retry: Option<u64>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SseError {
    #[error("SSE frame exceeded {limit} bytes")]
    FrameTooLarge { limit: usize },
    #[error("SSE input was not valid UTF-8")]
    InvalidUtf8,
    #[error("SSE retry field was not an unsigned decimal")]
    InvalidRetry,
}

struct FrameBuilder {
    max_frame_bytes: usize,
    event: Option<String>,
    data: String,
    data_seen: bool,
    id: Option<String>,
    retry: Option<u64>,
    frame_started: bool,
    frame_bytes: usize,
}

impl FrameBuilder {
    fn new(max_frame_bytes: usize) -> Self {
        Self {
            max_frame_bytes,
            event: None,
            data: String::new(),
            data_seen: false,
            id: None,
            retry: None,
            frame_started: false,
            frame_bytes: 0,
        }
    }

    fn handle_line(&mut self, line: &[u8]) -> Result<Option<SseFrame>, SseError> {
        if line.len() > self.max_frame_bytes {
            return Err(SseError::FrameTooLarge {
                limit: self.max_frame_bytes,
            });
        }
        let line = str::from_utf8(line).map_err(|_| SseError::InvalidUtf8)?;
        if line.is_empty() {
            return Ok(self.dispatch());
        }
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = line.split_once(':').map_or((line, ""), |(field, value)| {
            (field, value.strip_prefix(' ').unwrap_or(value))
        });
        self.frame_started = true;
        self.frame_bytes =
            self.frame_bytes
                .checked_add(line.len())
                .ok_or(SseError::FrameTooLarge {
                    limit: self.max_frame_bytes,
                })?;
        if self.frame_bytes > self.max_frame_bytes {
            return Err(SseError::FrameTooLarge {
                limit: self.max_frame_bytes,
            });
        }
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => {
                if self.data_seen {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.data_seen = true;
            }
            "id" => self.id = Some(value.to_owned()),
            "retry" => {
                if !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(SseError::InvalidRetry);
                }
                self.retry = Some(value.parse().map_err(|_| SseError::InvalidRetry)?);
            }
            _ => (),
        }
        Ok(None)
    }

    fn dispatch(&mut self) -> Option<SseFrame> {
        if !self.frame_started {
            return None;
        }
        let frame = SseFrame {
            event: self.event.take(),
            data: std::mem::take(&mut self.data),
            id: self.id.take(),
            retry: self.retry.take(),
        };
        self.data_seen = false;
        self.frame_started = false;
        self.frame_bytes = 0;
        Some(frame)
    }
}

pub struct SseDecoder {
    /// Holds only an incomplete line crossing chunk boundaries (including a
    /// trailing bare `\r` awaiting the next byte to distinguish `\r\n`).
    residual: Vec<u8>,
    builder: FrameBuilder,
}

impl SseDecoder {
    pub(crate) fn has_pending_data(&self) -> bool {
        // Even the first byte of a field may precede billable output. A
        // comment or an empty line alone is only a keepalive.
        self.builder.frame_started || !matches!(self.residual.first(), None | Some(b':' | b'\r'))
    }

    pub fn new(max_frame_bytes: usize) -> Self {
        Self {
            residual: Vec::new(),
            builder: FrameBuilder::new(max_frame_bytes),
        }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, SseError> {
        if chunk.is_empty() {
            return Ok(Vec::new());
        }
        let mut frames = Vec::new();
        let mut rest = chunk;

        if !self.residual.is_empty() {
            if self.residual.last() == Some(&b'\r') {
                let line_len = self.residual.len() - 1;
                let result = self.builder.handle_line(&self.residual[..line_len]);
                self.residual.clear();
                if let Some(frame) = result? {
                    frames.push(frame);
                }
                if rest[0] == b'\n' {
                    rest = &rest[1..];
                }
            } else if let Some((line_len, consumed)) = line_boundary(rest, false) {
                self.check_residual_budget(&rest[..line_len])?;
                self.residual.extend_from_slice(&rest[..line_len]);
                let result = self.builder.handle_line(&self.residual);
                self.residual.clear();
                if let Some(frame) = result? {
                    frames.push(frame);
                }
                rest = &rest[consumed..];
            } else {
                let content_len = rest.len() - usize::from(rest.last() == Some(&b'\r'));
                self.check_residual_budget(&rest[..content_len])?;
                self.residual.extend_from_slice(rest);
                return Ok(frames);
            }
        }

        // Fast path: parse complete lines directly from borrowed slices of `rest`.
        while let Some((line_len, consumed)) = line_boundary(rest, false) {
            if let Some(frame) = self.builder.handle_line(&rest[..line_len])? {
                frames.push(frame);
            }
            rest = &rest[consumed..];
        }

        if !rest.is_empty() {
            let content_len = rest.len() - usize::from(rest.last() == Some(&b'\r'));
            self.check_residual_budget(&rest[..content_len])?;
            self.residual.extend_from_slice(rest);
        }

        Ok(frames)
    }

    pub fn finish(&mut self) -> Result<Vec<SseFrame>, SseError> {
        let mut frames = Vec::new();
        if !self.residual.is_empty() {
            let line_len = self.residual.len() - usize::from(self.residual.last() == Some(&b'\r'));
            let result = self.builder.handle_line(&self.residual[..line_len]);
            self.residual.clear();
            if let Some(frame) = result? {
                frames.push(frame);
            }
        }
        if let Some(frame) = self.builder.dispatch() {
            frames.push(frame);
        }
        Ok(frames)
    }

    fn check_residual_budget(&self, additional: &[u8]) -> Result<(), SseError> {
        let comment = self.residual.first().or(additional.first()) == Some(&b':');
        let used = if comment { 0 } else { self.builder.frame_bytes };
        let total = self.residual.len().saturating_add(additional.len());
        if total > self.builder.max_frame_bytes.saturating_sub(used) {
            return Err(SseError::FrameTooLarge {
                limit: self.builder.max_frame_bytes,
            });
        }
        Ok(())
    }
}

fn line_boundary(buffer: &[u8], end_of_input: bool) -> Option<(usize, usize)> {
    for (index, byte) in buffer.iter().copied().enumerate() {
        match byte {
            b'\n' => return Some((index, index + 1)),
            b'\r' if index + 1 < buffer.len() => {
                return Some((index, index + usize::from(buffer[index + 1] == b'\n') + 1));
            }
            b'\r' if end_of_input => return Some((index, index + 1)),
            _ => (),
        }
    }
    if end_of_input && !buffer.is_empty() {
        Some((buffer.len(), buffer.len()))
    } else {
        None
    }
}
