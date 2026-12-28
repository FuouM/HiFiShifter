//! Capture runtime: records host playback audio by project position into the plugin's own
//! timeline.
//!
//! Design notes: docs/backend/hifishifter-capture/lib.md
// `missing_docs` is allowed on modules that were `pub(crate)` internals of the VST3 crate;
// see docs/backend/hifishifter-capture/lib.md.
#[allow(missing_docs)]
pub mod alignment_tracker;
#[allow(missing_docs)]
pub mod project_map;
#[allow(missing_docs)]
pub mod recorder;
#[allow(missing_docs)]
pub mod sidecar;
#[allow(missing_docs)]
pub mod status;
pub mod store;
#[allow(missing_docs)]
pub mod tape_index;
#[allow(missing_docs)]
pub mod timeline;
pub mod transport;
pub mod types;

pub use project_map::{
    AnchorOrigin, AnchorOutcome, AnchorPolicy, AnchorSource, FeedAnchor, ProjectMapCell,
    ProjectMapSegment,
};
pub use store::{
    CaptureOptions, CaptureSpan, CaptureStatus, CaptureStore, MaterialSpan, MaterialSummary,
    MissingCapture, RecordingStatus, TakeSummary,
};
pub use types::{CapturePcm, CaptureRegion, CaptureTape};
