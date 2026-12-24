//! Host thread identity table: who is on which thread, and how to deliver a request there.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/host_threads.md

use ara2_bridge::plugin::PlaybackRequestHandle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::ThreadId;

/// One host playback request (an enum so model re-entry cannot be expressed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PlaybackRequest {
    Start,
    /// Stop and put the playhead at the given second; one request (see the design notes).
    StopAtPosition(f64),
    SetPosition(f64),
}

impl PlaybackRequest {
    fn execute(self, handle: &PlaybackRequestHandle) -> Result<(), String> {
        match self {
            PlaybackRequest::Start => handle.start().map_err(|error| error.to_string()),
            PlaybackRequest::SetPosition(seconds) => handle
                .set_position(seconds)
                .map_err(|error| error.to_string()),
            PlaybackRequest::StopAtPosition(seconds) => {
                handle.stop().map_err(|error| error.to_string())?;
                handle
                    .set_position(seconds)
                    .map_err(|error| error.to_string())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ModelThreadError {
    /// Queued, not executed in time; runs on the host's next model callback unless superseded.
    Queued,
    Failed(String),
}

impl ModelThreadError {
    pub(crate) fn message(self) -> String {
        match self {
            ModelThreadError::Queued => {
                "the ARA host has not called back on its model thread yet; the request stays queued"
                    .to_owned()
            }
            ModelThreadError::Failed(reason) => reason,
        }
    }
}

/// Decides which transport request is newest; per endpoint and per intent kind (design notes).
#[derive(Default)]
pub(crate) struct SupersessionDomain {
    transport: AtomicU64,
    position: AtomicU64,
}

impl SupersessionDomain {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn counter(&self, request: &PlaybackRequest) -> &AtomicU64 {
        match request {
            PlaybackRequest::Start | PlaybackRequest::StopAtPosition(_) => &self.transport,
            PlaybackRequest::SetPosition(_) => &self.position,
        }
    }

    fn take_ticket(&self, request: &PlaybackRequest) -> u64 {
        self.counter(request).fetch_add(1, Ordering::AcqRel) + 1
    }

    fn ticket_is_current(&self, request: &PlaybackRequest, ticket: u64) -> bool {
        self.counter(request).load(Ordering::Acquire) == ticket
    }
}

/// How long the poster waits for an immediate result (same as the `host::marshal` pickup timeout).
pub(crate) const MODEL_REQUEST_GRACE: std::time::Duration = std::time::Duration::from_millis(250);

/// Delivers one playback request to the ARA model thread (`domain`: see [`SupersessionDomain`]).
///
/// `Ok(Ok(()))` = accepted; `Ok(Err(reason))` = refused or superseded; `Err(Queued)` = runs later.
pub(crate) fn on_ara_model(
    domain: Arc<SupersessionDomain>,
    target: ThreadId,
    handle: PlaybackRequestHandle,
    request: PlaybackRequest,
) -> Result<Result<(), String>, ModelThreadError> {
    let ticket = domain.take_ticket(&request);
    deliver(target, move || {
        // Superseded by a newer request of the same kind on this endpoint: do nothing.
        if !domain.ticket_is_current(&request, ticket) {
            return Err("superseded by a newer transport request".to_owned());
        }
        request.execute(&handle)
    })
}

/// Send one playback request to the ARA model thread and report whether it is
/// merely queued. Shared by the GUI transport controls and the MCP Hub.
pub(crate) fn request_host_playback(
    endpoint: &crate::render::document::PlaybackEndpoint,
    request: PlaybackRequest,
) -> Result<bool, String> {
    match on_ara_model(
        endpoint.supersession.clone(),
        endpoint.thread,
        endpoint.handle.clone(),
        request,
    ) {
        Ok(Ok(())) => Ok(false),
        Ok(Err(reason)) => Err(reason),
        Err(ModelThreadError::Queued) => Ok(true),
        Err(error) => Err(error.message()),
    }
}

/// Runs `job` on the target thread: inline there, otherwise queued with a bounded wait.
fn deliver<R: Send + 'static>(
    target: ThreadId,
    job: impl FnOnce() -> R + Send + 'static,
) -> Result<R, ModelThreadError> {
    if std::thread::current().id() == target {
        return Ok(job());
    }
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let posted = crate::host::marshal::post_owned(
        target,
        Box::new(move || {
            // The receiver may be gone (caller timed out); the job must run to completion anyway.
            let _ = sender.send(job());
        }),
    );
    if !posted {
        return Err(ModelThreadError::Failed(
            "the ARA model thread queue is full; the host is not draining it".to_owned(),
        ));
    }
    match receiver.recv_timeout(MODEL_REQUEST_GRACE) {
        Ok(value) => Ok(value),
        Err(_) => Err(ModelThreadError::Queued),
    }
}

#[cfg(test)]
mod tests;
