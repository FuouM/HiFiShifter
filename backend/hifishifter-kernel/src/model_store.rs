//! Shared model store: lets the standalone App, VST3 and CLAP plugins share one set of model files.
//!
//! Resolution order: `HIFISHIFTER_MODELS_DIR` > user-supplied dir (models-user, per-file
//! override) > shared store candidates > own bundle.
//!
//! Design notes: docs/backend/hifishifter-kernel/model_store.md

use std::path::{Path, PathBuf};

/// Optional model subdirectories; they do not take part in judging whether the shared store is
/// complete. GAME is an incremental model, and counting it would make the program refuse to
/// register the store or make a build think the whole model tree is ready.
pub const OPTIONAL_MODEL_DIRS: &[&str] = &["GAME/"];

/// Environment variable overriding the model directory (CI, troubleshooting, custom layouts).
pub const MODELS_DIR_ENV: &str = "HIFISHIFTER_MODELS_DIR";

/// Model manifest file name; both bundles must carry it, or the store's usability cannot be judged.
pub const MANIFEST_FILE: &str = "models.json";

/// Name of the user-supplied model directory (under the local data directory): the official
/// entry for people who want to swap models, overriding per file (see docs page).
pub const USER_MODELS_SUBDIR: &str = "models-user";

/// Full path of the user-supplied model directory.
pub fn user_models_dir() -> PathBuf {
    crate::app_paths::local_data_subdir(USER_MODELS_SUBDIR)
}

/// One file in the manifest.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ModelFile {
    /// Path relative to the model root, separated by `/`.
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Model manifest: version + file table.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ModelManifest {
    /// Version derived from content (digest of all files' sha256).
    pub version: String,
    pub files: Vec<ModelFile>,
}

/// Where the models come from (for logs and diagnostics).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSource {
    /// Explicitly set by the environment variable.
    Override,
    /// The shared store.
    Shared,
    /// The copy in its own bundle.
    Bundle,
}

impl ModelSource {
    /// Stable identifier (written to logs and diagnostic bundles; independent of UI language).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::Shared => "shared",
            Self::Bundle => "bundle",
        }
    }
}

/// Resolution result.
#[derive(Debug, Clone)]
pub struct ModelOrigin {
    pub dir: PathBuf,
    pub source: ModelSource,
    /// Whether the shared store was created by this call (true on first run).
    pub published: bool,
    /// Version from the manifest (derived from model content); `None` without a bundle manifest.
    pub version: Option<String>,
    /// Whether the per-file override of the user-supplied dir (`models-user`) took effect. A
    /// boolean, not a source: the override is per file and other files still come from the install
    /// source `dir` points to, so `source` must stay faithful to `dir`.
    pub user_overlay: bool,
}

impl ModelOrigin {
    /// One readable line describing the origin: source + directory + version + whether just
    /// published. Centralized because App and plugin once each had a copy of this match that
    /// drifted, and "where do the models come from" is the first thing to check on an "inference
    /// unavailable" report.
    pub fn describe(&self) -> String {
        let version = self.version.as_deref().unwrap_or("unknown");
        format!(
            "{} ({}, version {version}{}{})",
            self.dir.display(),
            self.source.as_str(),
            if self.published {
                ", just published"
            } else {
                ""
            },
            if self.user_overlay {
                ", user-overlay"
            } else {
                ""
            },
        )
    }
}

/// Reads the manifest; `None` when missing or corrupt (callers fall back to the old behavior).
pub fn read_manifest(models_dir: &Path) -> Option<ModelManifest> {
    let raw = std::fs::read_to_string(models_dir.join(MANIFEST_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Cheap validation: every manifest file exists with the same byte size. No sha256, because this
/// is on the startup path (hashing all weights takes hundreds of ms) and equal sizes already catch
/// most real failures (interrupted copy, partial copy, mixed versions); full validation is left to
/// the diagnostic export.
pub fn looks_complete(models_dir: &Path, manifest: &ModelManifest) -> bool {
    if manifest.files.is_empty() {
        return false;
    }
    manifest.files.iter().all(|file| {
        if OPTIONAL_MODEL_DIRS
            .iter()
            .any(|prefix| file.path.starts_with(prefix))
        {
            return true;
        }
        std::fs::metadata(models_dir.join(&file.path))
            .map(|meta| meta.is_file() && meta.len() == file.bytes)
            .unwrap_or(false)
    })
}

/// Candidate locations of this version in the shared store, by priority. Installers write to
/// different places per platform, so runtime must try each one (see docs page).
pub fn shared_store_dirs(version: &str) -> Vec<PathBuf> {
    crate::app_paths::shared_data_dirs()
        .into_iter()
        .map(|root| root.join("models").join(version))
        .collect()
}

/// Preferred location of this version in the shared store (single-value API; resolution uses
/// [`shared_store_dirs`]).
pub fn shared_store_dir(version: &str) -> Option<PathBuf> {
    shared_store_dirs(version).into_iter().next()
}
/// Publishes a complete model directory to the shared store. Hard links are preferred (zero
/// extra bytes on the same volume), falling back to copying. It writes a temp directory and renames
/// atomically so a mid-way failure cannot leave a store that "looks present but lacks files".
fn publish(source_dir: &Path, manifest: &ModelManifest, target_dir: &Path) -> Result<(), String> {
    if let Some(parent) = target_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    // A fixed suffix instead of a random name: a leftover after a failed hard link can be
    // overwritten next run.
    let staging = target_dir.with_extension("publishing");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("create {}: {e}", staging.display()))?;

    let copy_result = (|| -> Result<(), String> {
        for file in &manifest.files {
            let from = source_dir.join(&file.path);
            let to = staging.join(&file.path);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("create {}: {e}", parent.display()))?;
            }
            if std::fs::hard_link(&from, &to).is_err() {
                std::fs::copy(&from, &to)
                    .map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))?;
            }
        }
        // Publish the manifest too: without it the next start cannot judge whether the store is
        // usable.
        std::fs::copy(source_dir.join(MANIFEST_FILE), staging.join(MANIFEST_FILE))
            .map_err(|e| format!("copy manifest: {e}"))?;
        Ok(())
    })();

    if let Err(error) = copy_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }

    // Delete an existing target first (it may be a broken store left by an interrupted run).
    if target_dir.exists() {
        let _ = std::fs::remove_dir_all(target_dir);
    }
    std::fs::rename(&staging, target_dir).map_err(|e| {
        let _ = std::fs::remove_dir_all(&staging);
        format!("publish {}: {e}", target_dir.display())
    })
}

/// Resolves the model directory and registers it in [`crate::model_paths`]. `bundle_models` is
/// the model directory of the caller's own bundle (App: `resource_dir()/models`, plugin:
/// `Contents/Resources/models`). Returns the source actually used. Never fails because the shared
/// store is unusable: the worst case is falling back to the bundle.
pub fn resolve_and_register(bundle_models: &Path) -> Result<ModelOrigin, String> {
    resolve_models(bundle_models, true, &user_models_dir(), true)
}

/// Plug-in initialization cannot copy a model library on the host UI thread.
/// Prefer an existing shared version, otherwise register the self-contained bundle.
pub fn resolve_and_register_without_publish(bundle_models: &Path) -> Result<ModelOrigin, String> {
    resolve_models(bundle_models, false, &user_models_dir(), true)
}

fn resolve_models(
    bundle_models: &Path,
    allow_publish: bool,
    user_dir: &Path,
    do_register: bool,
) -> Result<ModelOrigin, String> {
    // 1) Explicit override: use it directly, no shared-store creation (the user may point
    // elsewhere on purpose).
    if let Some(raw) = std::env::var_os(MODELS_DIR_ENV) {
        let raw = raw.to_string_lossy().trim().to_owned();
        if !raw.is_empty() {
            let dir = PathBuf::from(raw);
            if survey_models(&dir, do_register) {
                return Ok(ModelOrigin {
                    version: read_manifest(&dir).map(|manifest| manifest.version),
                    dir,
                    source: ModelSource::Override,
                    published: false,
                    user_overlay: false,
                });
            }
            log::warn!("{MODELS_DIR_ENV} 指向的目录缺少模型文件：{}", dir.display());
        }
    }

    // 2) User-supplied dir: register first, effective per file. `crate::model_paths` is
    // write-once, so registering here means a file present in models-user wins that slot while
    // missing ones stay open for the shared store/bundle (unlike `HIFISHIFTER_MODELS_DIR`, a
    // whole-tree override). No integrity check: user weights have no manifest, and the check is
    // inference loading itself (see `nsf_hifigan_onnx::probe_load`).
    let user_dir_used = survey_models(user_dir, do_register);
    if user_dir_used {
        log::info!(
            "models: 用户自备模型目录已生效（按件覆盖，缺的件用安装的模型兜底）：{}",
            user_dir.display()
        );
    } else if user_dir.is_dir() {
        // The dir exists but nothing was recognized: almost surely a wrong file name/layout. Not an
        // error (the install chain proceeds), but the log must answer "why is my model ignored".
        log::warn!(
            "models: 用户自备模型目录 {} 存在，但没有可识别的模型文件（应为 fcpe/fcpe.onnx、nsf_hifigan/pc_nsf_hifigan.onnx、hnsep/hnsep.onnx 或 GAME/）",
            user_dir.display()
        );
    }

    let bundle_manifest = read_manifest(bundle_models);
    let bundle_usable = bundle_manifest
        .as_ref()
        .map(|manifest| looks_complete(bundle_models, manifest))
        .unwrap_or(false);

    // 3) Shared store: used only when the manifest matches and the files are complete. On
    // non-Windows it is written by the unified installer; candidates are checked in order so
    // user-level and system-level installs can coexist without shadowing each other.
    if let Some(manifest) = &bundle_manifest {
        let shared_dirs = shared_store_dirs(&manifest.version);
        for shared in &shared_dirs {
            let stored = read_manifest(shared);
            let shared_usable = stored
                .as_ref()
                .map(|stored| stored.version == manifest.version && looks_complete(shared, stored))
                .unwrap_or(false);
            // Worth a log line: a manifest that does not match the files means someone touched the
            // store (interrupted update, manual replacement); name the mismatching files.
            if let Some(stored) = stored.filter(|_| !shared_usable) {
                let mismatched: Vec<&str> = stored
                    .files
                    .iter()
                    .filter(|file| {
                        !OPTIONAL_MODEL_DIRS
                            .iter()
                            .any(|prefix| file.path.starts_with(prefix))
                            && !std::fs::metadata(shared.join(&file.path))
                                .map(|meta| meta.is_file() && meta.len() == file.bytes)
                                .unwrap_or(false)
                    })
                    .map(|file| file.path.as_str())
                    .collect();
                log::warn!(
                    "models: 共享模型库 {} 版本 {} 文件不齐（{}），退回 bundle；如需自备模型请使用 {} 目录",
                    shared.display(),
                    stored.version,
                    if mismatched.is_empty() {
                        "版本不符".to_owned()
                    } else {
                        mismatched.join(", ")
                    },
                    user_dir.display()
                );
            }
            if shared_usable && survey_models(shared, do_register) {
                if user_dir_used {
                    log::info!(
                        "models: 其余模型来自共享库 {}（用户自备目录覆盖的件不受影响）",
                        shared.display()
                    );
                }
                return Ok(ModelOrigin {
                    dir: shared.clone(),
                    source: ModelSource::Shared,
                    published: false,
                    version: Some(manifest.version.clone()),
                    user_overlay: user_dir_used,
                });
            }
        }

        // 4) Other run forms never write the shared store (the unified package installed it, the
        // portable build keeps its bundle). Only the Windows App still creates the store from its
        // bundle on first launch (the plugin always has allow_publish=false).
        if bundle_usable && allow_publish && cfg!(windows) {
            if let Some(shared) = shared_dirs.first() {
                match publish(bundle_models, manifest, shared) {
                    Ok(()) => {
                        if survey_models(shared, do_register) {
                            return Ok(ModelOrigin {
                                dir: shared.clone(),
                                source: ModelSource::Shared,
                                published: true,
                                version: Some(manifest.version.clone()),
                                user_overlay: user_dir_used,
                            });
                        }
                    }
                    Err(error) => {
                        log::warn!("建立共享模型库失败，改用 bundle 内的副本：{error}");
                    }
                }
            }
        }
    }
    // 5) Fallback: the copy in the bundle (portable, manual install and non-Windows deliveries).
    if survey_models(bundle_models, do_register) {
        return Ok(ModelOrigin {
            dir: bundle_models.to_path_buf(),
            source: ModelSource::Bundle,
            published: false,
            version: bundle_manifest
                .as_ref()
                .map(|manifest| manifest.version.clone()),
            user_overlay: user_dir_used,
        });
    }

    Err(format!(
        "模型不可用：bundle 目录 {} 缺少模型文件或 {MANIFEST_FILE}",
        bundle_models.display()
    ))
}

/// Counts the recognizable model pieces by directory layout, registering them in
/// [`crate::model_paths`] when `do_register`. Returns whether at least one was recognized
/// (independent of registering, same list). Registering must be optional because the registry is
/// process-wide write-once, and tests that resolve fake temp dirs would drag later real-model tests
/// onto them (see docs page).
fn survey_models(dir: &Path, do_register: bool) -> bool {
    let fcpe = dir.join("fcpe/fcpe.onnx");
    let nsf = dir.join("nsf_hifigan");
    let hnsep = dir.join("hnsep");
    let game = dir.join("GAME");
    let mut any = false;
    if fcpe.is_file() {
        if do_register {
            crate::model_paths::set_fcpe_onnx_path(fcpe);
        }
        any = true;
    }
    if nsf.join("pc_nsf_hifigan.onnx").is_file() {
        if do_register {
            crate::model_paths::set_nsf_hifigan_model_dir(nsf);
        }
        any = true;
    }
    if hnsep.join("hnsep.onnx").is_file() {
        if do_register {
            crate::model_paths::set_hnsep_model_dir(hnsep);
        }
        any = true;
    }
    if crate::game_onnx::models_present(&game) {
        if do_register {
            crate::model_paths::set_game_model_dir(game);
        }
        any = true;
    }
    any
}

#[cfg(test)]
mod tests;
