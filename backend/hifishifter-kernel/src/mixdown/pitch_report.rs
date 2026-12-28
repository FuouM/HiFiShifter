//! What a mixdown did with the pitch edits it was asked to apply.

/// One clip whose required pitch processing was not applied.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PitchEditUnprocessed {
    pub clip_id: String,
    pub status: String,
    pub reason: String,
}

/// Aggregate result of applying pitch edits to a mixdown window.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PitchEditApplicationReport {
    pub requested: bool,
    pub applied: bool,
    pub applied_clip_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub applied_clip_ids: Vec<String>,
    pub unprocessed: Vec<PitchEditUnprocessed>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub status: String,
}

impl PitchEditApplicationReport {
    pub fn new(requested: bool) -> Self {
        Self {
            requested,
            applied: false,
            applied_clip_count: 0,
            applied_clip_ids: Vec::new(),
            unprocessed: Vec::new(),
            reason: None,
            status: if requested {
                "not_needed"
            } else {
                "not_requested"
            }
            .to_string(),
        }
    }

    pub fn mark_bypassed(&mut self, project_has_edits: bool) {
        if self.requested || !project_has_edits {
            return;
        }
        self.status = "bypassed".to_string();
        self.reason = Some("bypassed_by_request".to_string());
    }

    pub fn record(&mut self, clip_id: &str, outcome: &crate::pitch_editing::PitchEditApplication) {
        use crate::pitch_editing::PitchEditApplication;
        match outcome {
            PitchEditApplication::NotNeeded => {}
            PitchEditApplication::Applied => {
                if !self.applied_clip_ids.iter().any(|id| id == clip_id) {
                    self.applied_clip_ids.push(clip_id.to_string());
                }
                self.applied_clip_count = self.applied_clip_ids.len();
            }
            PitchEditApplication::Pending { reason }
            | PitchEditApplication::Unavailable { reason } => {
                let status = match outcome {
                    PitchEditApplication::Pending { .. } => "pending",
                    PitchEditApplication::Unavailable { .. } => "unavailable",
                    _ => unreachable!(),
                };
                self.unprocessed.push(PitchEditUnprocessed {
                    clip_id: clip_id.to_string(),
                    status: status.to_string(),
                    reason: reason.clone(),
                });
            }
        }
    }

    pub fn finalize(&mut self) {
        self.applied_clip_count = self.applied_clip_ids.len();
        if !self.requested {
            self.applied = false;
            return;
        }
        if let Some(first) = self.unprocessed.first() {
            self.applied = false;
            self.status = first.status.clone();
            self.reason = Some(first.reason.clone());
        } else if self.applied_clip_count > 0 {
            self.applied = true;
            self.status = "applied".to_string();
            self.reason = None;
        } else {
            self.applied = false;
            self.status = "not_needed".to_string();
            self.reason = Some("no_pitch_edit_needed".to_string());
        }
    }

    /// Merge per-chunk reports (streaming WAV) without double-counting clips
    /// that span more than one chunk.
    pub fn merge(&mut self, other: &PitchEditApplicationReport) {
        self.requested = self.requested || other.requested;
        for id in &other.applied_clip_ids {
            if !self.applied_clip_ids.iter().any(|existing| existing == id) {
                self.applied_clip_ids.push(id.clone());
            }
        }
        for item in &other.unprocessed {
            if !self
                .unprocessed
                .iter()
                .any(|existing| existing.clip_id == item.clip_id)
            {
                self.unprocessed.push(item.clone());
            }
        }
        if other.status == "bypassed" {
            self.status = "bypassed".to_string();
            self.reason = other.reason.clone();
        }
    }
}

/// Detailed mixdown result used by file export and preview (carries the
/// truthful pitch-edit application report alongside the rendered PCM).
#[derive(Debug, Clone)]
pub struct MixdownRenderOutput {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_sec: f64,
    pub samples: Vec<f32>,
    pub pitch_edit_application: PitchEditApplicationReport,
}
