//! Per-clip rendering state tracking, used for incremental rendering and dynamic pause/resume.

use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Mutex,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ClipRenderingState {
    Pending,
    Rendering,
    Ready,
    Failed,
}

#[derive(Debug, Clone)]
pub struct ClipRenderingInfo {
    pub state: ClipRenderingState,
    /// Render progress, 0.0 to 1.0.
    pub progress: f32,
    /// Error message (when `state` is Failed).
    pub error: Option<String>,
    /// Render start time (for timeout detection).
    pub start_time: Option<std::time::Instant>,
}

pub struct ClipRenderingStateManager {
    states: HashMap<String, ClipRenderingInfo>,
    /// Render timeout in seconds.
    timeout_seconds: u32,
    /// Bumped on every state change (lets callers detect changes).
    change_counter: AtomicU32,
}

impl ClipRenderingStateManager {
    pub fn new(timeout_seconds: u32) -> Self {
        Self {
            states: HashMap::new(),
            timeout_seconds,
            change_counter: AtomicU32::new(0),
        }
    }

    pub fn set_state(
        &mut self,
        clip_id: &str,
        state: ClipRenderingState,
        progress: f32,
        error: Option<String>,
    ) {
        let now = std::time::Instant::now();
        let start_time = match state {
            ClipRenderingState::Rendering => Some(now),
            _ => None,
        };

        let info = ClipRenderingInfo {
            state,
            progress: progress.clamp(0.0, 1.0),
            error,
            start_time,
        };

        self.states.insert(clip_id.to_string(), info);
        self.change_counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn get_state(&self, clip_id: &str) -> Option<&ClipRenderingInfo> {
        self.states.get(clip_id)
    }

    pub fn is_ready(&self, clip_id: &str) -> bool {
        self.states
            .get(clip_id)
            .map(|info| info.state == ClipRenderingState::Ready)
            .unwrap_or(false)
    }

    pub fn is_rendering(&self, clip_id: &str) -> bool {
        self.states
            .get(clip_id)
            .map(|info| info.state == ClipRenderingState::Rendering)
            .unwrap_or(false)
    }

    pub fn is_failed(&self, clip_id: &str) -> bool {
        self.states
            .get(clip_id)
            .map(|info| info.state == ClipRenderingState::Failed)
            .unwrap_or(false)
    }

    pub fn is_pending(&self, clip_id: &str) -> bool {
        self.states
            .get(clip_id)
            .map(|info| info.state == ClipRenderingState::Pending)
            .unwrap_or(false)
    }

    pub fn get_rendering_clips(&self) -> Vec<String> {
        self.states
            .iter()
            .filter(|(_, info)| info.state == ClipRenderingState::Rendering)
            .map(|(clip_id, _)| clip_id.clone())
            .collect()
    }

    pub fn get_ready_clips(&self) -> Vec<String> {
        self.states
            .iter()
            .filter(|(_, info)| info.state == ClipRenderingState::Ready)
            .map(|(clip_id, _)| clip_id.clone())
            .collect()
    }

    pub fn get_failed_clips(&self) -> Vec<String> {
        self.states
            .iter()
            .filter(|(_, info)| info.state == ClipRenderingState::Failed)
            .map(|(clip_id, _)| clip_id.clone())
            .collect()
    }

    /// Marks timed-out renders as Failed and returns their clip ids.
    pub fn cleanup_timeouts(&mut self) -> Vec<String> {
        let now = std::time::Instant::now();
        let timeout_duration = std::time::Duration::from_secs(self.timeout_seconds as u64);

        let mut timed_out = Vec::new();

        for (clip_id, info) in &mut self.states {
            if info.state == ClipRenderingState::Rendering {
                if let Some(start_time) = info.start_time {
                    if now.duration_since(start_time) > timeout_duration {
                        info.state = ClipRenderingState::Failed;
                        info.error = Some("渲染超时".to_string());
                        timed_out.push(clip_id.clone());
                    }
                }
            }
        }

        if !timed_out.is_empty() {
            self.change_counter.fetch_add(1, Ordering::Relaxed);
        }

        timed_out
    }

    pub fn get_change_counter(&self) -> u32 {
        self.change_counter.load(Ordering::Relaxed)
    }

    pub fn remove_state(&mut self, clip_id: &str) -> bool {
        if self.states.remove(clip_id).is_some() {
            self.change_counter.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.states.clear();
        self.change_counter.fetch_add(1, Ordering::Relaxed);
    }
}

static GLOBAL_CLIP_RENDERING_STATE: std::sync::OnceLock<Mutex<ClipRenderingStateManager>> =
    std::sync::OnceLock::new();

/// The process-wide manager.
pub fn global_clip_rendering_state() -> &'static Mutex<ClipRenderingStateManager> {
    GLOBAL_CLIP_RENDERING_STATE.get_or_init(|| {
        Mutex::new(ClipRenderingStateManager::new(30)) // default timeout: 30 s
    })
}

/// Clears all clip rendering state. The table only grows (`remove_state` runs only on track
/// deletion), so entries of old clip ids would accumulate across project switches.
pub fn clear_all_clip_rendering_state() {
    if let Ok(mut manager) = global_clip_rendering_state().lock() {
        manager.clear();
    }
}

/// Rendering state event (for frontend display).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ClipRenderingStateEvent {
    pub clip_id: String,
    pub state: ClipRenderingState,
    /// Render progress, 0.0 to 1.0.
    pub progress: f32,
    pub error: Option<String>,
}

impl ClipRenderingStateEvent {
    pub fn new(
        clip_id: String,
        state: ClipRenderingState,
        progress: f32,
        error: Option<String>,
    ) -> Self {
        Self {
            clip_id,
            state,
            progress: progress.clamp(0.0, 1.0),
            error,
        }
    }
}

impl std::fmt::Display for ClipRenderingState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClipRenderingState::Pending => write!(f, "pending"),
            ClipRenderingState::Rendering => write!(f, "rendering"),
            ClipRenderingState::Ready => write!(f, "ready"),
            ClipRenderingState::Failed => write!(f, "failed"),
        }
    }
}
