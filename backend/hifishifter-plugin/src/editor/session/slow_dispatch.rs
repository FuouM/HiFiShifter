//! The actor's hand-over to the slow lane: which slow commands pass through the actor first, the
//! checks repeated when a queued request reaches it, and the frozen timeline of the MIDI export.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/session.md

use super::*;
use hifishifter_plugin_core::sync;

/// The reply to a request whose dispatch from the actor to the slow lane failed.
pub(super) fn dispatch_failure(request: &UiRequest, error: &str) -> Value {
    json!({
        "version":1,
        "viewId":request.sink.view_id,
        "id":request.id,
        "ok":false,
        "errorKind":crate::editor::classify_error(error),
        "errorCode":crate::editor::errors::terminal_error_code(error),
        "error":error,
    })
}

impl EditorSession {
    /// Hands a slow command over. Commands that read the session go through the actor, which
    /// freezes the timeline they need; the others go to the slow lane right away.
    pub(super) fn submit_slow(&self, request: UiRequest, lease: Option<u64>) -> Result<(), String> {
        let job = match request.command.as_str() {
            "analyze_clip_syllables" => Job::EnqueueSyllableAnalysis(request, lease),
            "export_pitch_to_midi" => Job::EnqueuePitchMidiExport(request, lease),
            _ => {
                let command = request.command.clone();
                let args = request.args;
                return crate::editor::slow_lane::submit(
                    crate::editor::slow_lane::SlowTask::reply(
                        request.id,
                        request.command,
                        request.sink,
                        Box::new(move || {
                            crate::editor::commands::dispatch_slow(&command, &args).unwrap_or_else(
                                || Err("command is not dispatchable on the slow lane".into()),
                            )
                        }),
                    ),
                );
            }
        };
        self.queue
            .try_send(job)
            .map_err(|error| format!("editor queue unavailable: {error}"))
    }

    /// Repeats `enqueue`'s lease and view checks once a queued request reaches the actor.
    pub(super) fn recheck_queued_route(
        &self,
        request: &UiRequest,
        lease: Option<u64>,
    ) -> Result<(), String> {
        if let Some(link) = &request.link {
            if let Some(document) = self.document() {
                if Some(link.authorize(&document)?) != lease {
                    return Err(crate::editor::errors::ROUTE_CHANGED_WHILE_QUEUED.error());
                }
            } else if lease.is_some() {
                return Err(crate::editor::errors::ROUTE_CHANGED_WHILE_QUEUED.error());
            }
            let views = self.views.lock_or_recover();
            match views.get(&request.sink.view_id) {
                Some(view) if !Arc::ptr_eq(&view.sink.closed, &request.sink.closed) => {
                    return Err("editor view identity mismatch".into());
                }
                None if !request.sink.closed.load(Ordering::Acquire) => {
                    return Err("editor view closed or unknown".into());
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Freezes the timeline and sends the export to the slow lane, which replies through the sink.
    pub(super) fn dispatch_pitch_midi_export(
        &self,
        request: &UiRequest,
        lease: Option<u64>,
    ) -> Result<(), String> {
        self.recheck_queued_route(request, lease)?;
        let export = crate::editor::commands::pitch_midi_export_request_from_args(&request.args)?;
        let timeline = self
            .timeline
            .lock_or_recover_ranked(sync::LockRank::Timeline)
            .clone();
        crate::editor::slow_lane::submit(crate::editor::slow_lane::SlowTask::reply(
            request.id,
            request.command.clone(),
            request.sink.clone(),
            Box::new(move || {
                Ok(hifishifter_kernel::midi_export::export_pitch_to_midi(
                    &timeline, export,
                ))
            }),
        ))
    }
}
