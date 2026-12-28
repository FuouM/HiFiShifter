//! Project file model, serialization and load migrations.
//!
//! Design notes: docs/backend/hifishifter-kernel/project.md

mod format;
mod migrate;
mod paths;
mod save;
mod scale;

pub use format::{
    is_json_project_path, load_project_file, load_project_file_with_report,
    read_project_file_version, serialize_project_file_for_path, MediaEntry, ProjectFile,
    SynthConfig, CURRENT_PROJECT_FILE_VERSION,
};
pub use migrate::{
    finalize_timeline_for_session, finalize_timeline_for_session_with_receipt,
    load_boundary_migration_receipt, timeline_normalization_receipt, LoadMigrationReport,
};
pub use paths::{
    prepare_source_paths_for_save, project_name_from_path, resolve_source_paths_on_open,
};
pub use save::prepare_timeline_for_project_save;
pub use scale::{default_base_scale, CustomScale};

#[cfg(test)]
mod gain_migration_tests;
#[cfg(test)]
mod load_migration_tests;
#[cfg(test)]
mod serialization_tests;
#[cfg(test)]
mod tests;
