//! Deterministic local event testing. Use synthetic records only.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;

use super::{EventCapabilities, EventError, EventWriter};

/// Shared exact-byte conformance vectors for writers including Fastly. The
/// escaped newline consists of two characters, not a literal LF.
#[doc(hidden)]
pub const UTF8_RECORDS: [&str; 3] = [
    " ordinary text  ",
    "Gr\u{fc}\u{df}e \u{1f30d}",
    r#"{"message":"line\nnext"}"#,
];

/// Records accepted UTF-8 strings verbatim in memory. Clones share both the
/// recording and the queue of injected failures. This writer models no host limit.
#[derive(Clone, Default)]
pub struct RecordingEventWriter(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    failures: VecDeque<EventError>,
    records: Vec<String>,
}

impl RecordingEventWriter {
    /// Queue a failure for the next write that has not already been assigned a failure.
    #[inline]
    pub fn fail_next(&self, error: EventError) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .failures
            .push_back(error);
    }

    /// Snapshot all successfully submitted records, in recorded order.
    #[inline]
    #[must_use]
    pub fn records(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .records
            .clone()
    }
}

#[async_trait(?Send)]
impl EventWriter for RecordingEventWriter {
    #[inline]
    fn capabilities(&self) -> EventCapabilities {
        EventCapabilities::default()
    }

    #[inline]
    async fn write(&self, record: &str) -> Result<(), EventError> {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(error) = state.failures.pop_front() {
            return Err(error);
        }
        state.records.push(record.to_owned());
        Ok(())
    }
}

/// Submit shared conformance vectors without checking the transport's recording.
/// The caller must verify its own observed bytes against [`UTF8_RECORDS`].
///
/// # Errors
/// Returns the first write failure.
#[doc(hidden)]
#[inline]
pub async fn submit_utf8_records(writer: &dyn EventWriter) -> Result<(), EventError> {
    for record in UTF8_RECORDS {
        writer.write(record).await?;
    }
    Ok(())
}
