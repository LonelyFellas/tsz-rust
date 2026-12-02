//! Contiguous wall-clock intervals within the PUT handler. The enclosing http.request
//! span supplies request_id and service_version, including on early returns.
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum Stage {
    HandlerChecks,
    Acquire,
    Begin,
    RepairLock,
    SessionAccess,
    ListLock,
    TestScopeLock,
    EntryLock,
    EntryAccess,
    Validate,
    WriteResources,
    WriteProjection,
    WriteRevision,
    Readback,
    Commit,
    ClientProjection,
}

pub(super) struct SaveTiming {
    request_span: tracing::Span,
    since: Instant,
    current: Stage,
    micros: [Option<u64>; Stage::ClientProjection as usize + 1],
    senses: usize,
}

impl SaveTiming {
    pub(super) fn new(senses: usize) -> Self {
        Self {
            request_span: tracing::Span::current(),
            since: Instant::now(),
            current: Stage::HandlerChecks,
            micros: [None; Stage::ClientProjection as usize + 1],
            senses,
        }
    }

    fn record_until(&mut self, now: Instant) {
        self.micros[self.current as usize] = Some((now - self.since).as_micros() as u64);
        self.since = now;
    }

    pub(super) fn enter(&mut self, next: Stage) {
        self.record_until(Instant::now());
        self.current = next;
    }
}

impl Drop for SaveTiming {
    fn drop(&mut self) {
        use Stage::*;
        self.record_until(Instant::now());
        let us = &self.micros;
        tracing::info!(
            parent: &self.request_span,
            event = "lexicon_next_save_timing",
            senses = self.senses,
            handler_checks_us = us[HandlerChecks as usize],
            acquire_us = us[Acquire as usize],
            begin_us = us[Begin as usize],
            repair_lock_us = us[RepairLock as usize],
            session_access_us = us[SessionAccess as usize],
            list_lock_us = us[ListLock as usize],
            test_scope_lock_us = us[TestScopeLock as usize],
            entry_lock_us = us[EntryLock as usize],
            entry_access_us = us[EntryAccess as usize],
            validate_us = us[Validate as usize],
            write_resources_us = us[WriteResources as usize],
            write_projection_us = us[WriteProjection as usize],
            write_revision_us = us[WriteRevision as usize],
            readback_us = us[Readback as usize],
            commit_us = us[Commit as usize],
            client_projection_us = us[ClientProjection as usize],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek};

    #[test]
    fn cancellation_outside_request_span_keeps_partial_sample_correlated() {
        let mut output = tempfile::tempfile().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(output.try_clone().unwrap())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let timing = tracing::info_span!("http.request", request_id = "sample-request")
                .in_scope(|| {
                    let mut timer = SaveTiming::new(3);
                    timer.enter(Stage::Acquire);
                    timer
                });
            drop(timing);
        });
        output.rewind().unwrap();
        let mut log = String::new();
        output.read_to_string(&mut log).unwrap();
        assert!(log.contains("request_id=\"sample-request\""));
        assert!(log.contains("event=\"lexicon_next_save_timing\""));
        assert!(log.contains("acquire_us="));
        assert!(!log.contains("commit_us="));
    }
}
