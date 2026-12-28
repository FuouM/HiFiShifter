//! Project media path handling: relative paths on save, resolution on open.

use crate::state::TimelineState;
use crate::unicode_path::{
    normalize_relative_path, normalize_relative_path_nfd, normalize_text_nfc, normalize_text_nfd,
};
use std::path::Component;
use std::path::{Path, PathBuf};

pub fn project_name_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string()
}

/// Strip a Windows verbatim prefix so a canonical path and a display path
/// compare by the same components (`\\?\D:\a` and `D:\a` are the same path).
fn comparable_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn compute_relative_source_path(source_path: &Path, project_path: &Path) -> Option<String> {
    // The source path may be a canonical path (verbatim on Windows) while the
    // project path is a display path (or vice versa). Normalise both sides so
    // the common prefix is comparable.
    let source_path = comparable_path(source_path);
    let project_path = comparable_path(project_path);
    let source_path = source_path.as_path();
    let project_path = project_path.as_path();
    let project_dir = project_path.parent().unwrap_or_else(|| Path::new("."));
    let base_dir_abs = if project_dir.is_absolute() {
        project_dir.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(project_dir)
    };
    let source_abs = if source_path.is_absolute() {
        source_path.to_path_buf()
    } else {
        base_dir_abs.join(source_path)
    };

    let base_components: Vec<Component<'_>> = base_dir_abs.components().collect();
    let source_components: Vec<Component<'_>> = source_abs.components().collect();

    let mut common = 0usize;
    while common < base_components.len()
        && common < source_components.len()
        && base_components[common] == source_components[common]
    {
        common += 1;
    }

    if common == 0 {
        return None;
    }

    let mut rel_parts: Vec<String> = Vec::new();

    for comp in &base_components[common..] {
        if matches!(comp, Component::Normal(_)) {
            rel_parts.push("..".to_string());
        }
    }

    for comp in &source_components[common..] {
        match comp {
            Component::Normal(part) => rel_parts.push(part.to_string_lossy().to_string()),
            Component::ParentDir => rel_parts.push("..".to_string()),
            Component::CurDir => {}
            _ => {}
        }
    }

    if rel_parts.is_empty() {
        return None;
    }

    Some(normalize_relative_path(&rel_parts.join("/")))
}

pub fn prepare_source_paths_for_save(mut tl: TimelineState, project_path: &Path) -> TimelineState {
    tl.sync_clip_takes_from_flat();
    for c in tl.clips.iter_mut() {
        for take in &mut c.takes {
            if let Some(sp) = take.source_path.clone() {
                let trimmed = sp.trim();
                if trimmed.is_empty() {
                    take.source_path_relative = None;
                } else {
                    let p = PathBuf::from(trimmed);
                    if p.is_absolute() {
                        take.source_path_relative = compute_relative_source_path(&p, project_path);
                    } else {
                        take.source_path_relative = Some(normalize_relative_path(trimmed));
                    }
                }
            } else {
                take.source_path_relative = None;
            }
        }
        // Keep the in-memory projection of the active take consistent with the on-disk data.
        let active_take = c
            .active_take_id
            .as_deref()
            .and_then(|id| c.takes.iter().find(|t| t.id == id))
            .or_else(|| c.takes.first())
            .cloned();
        if let Some(take) = active_take {
            take.apply_to_clip(c);
        }
    }
    tl
}

pub fn resolve_source_paths_on_open(
    mut tl: TimelineState,
    project_path: &Path,
) -> (TimelineState, Vec<String>) {
    let dir = project_path.parent().unwrap_or_else(|| Path::new("."));
    let mut missing_files = std::collections::BTreeSet::new();

    for c in tl.clips.iter_mut() {
        for take in &mut c.takes {
            let source_path_raw = take
                .source_path
                .as_ref()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());
            let source_path_relative_raw = take
                .source_path_relative
                .as_ref()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty());

            let mut resolved_absolute: Option<String> = None;
            let mut missing_display_abs: Option<String> = None;

            // Prefer media packaged with this copy over a still-existing temporary original.
            if let Some(rel) = source_path_relative_raw.as_deref() {
                let local = Path::new(rel);
                if local.components().all(|c| {
                    matches!(
                        c,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                }) {
                    for candidate in [
                        dir.join(local),
                        dir.join(normalize_relative_path(rel)),
                        dir.join(normalize_relative_path_nfd(rel)),
                    ] {
                        if candidate.is_file() {
                            take.source_path_relative = candidate
                                .strip_prefix(dir)
                                .ok()
                                .map(|v| v.to_string_lossy().replace('\\', "/"));
                            resolved_absolute = Some(candidate.to_string_lossy().into_owned());
                            break;
                        }
                    }
                }
            }
            if let Some(sp) = source_path_raw
                .as_ref()
                .filter(|_| resolved_absolute.is_none())
            {
                // Read-time remapping of historical absolute paths after the layout migration
                // (`crate::app_paths_migrate`): only old roots known to app_paths are mapped, the
                // mapped file must exist, and nothing is written back.
                let p = crate::app_paths::remap_legacy_app_path(sp)
                    .unwrap_or_else(|| PathBuf::from(sp));
                if p.is_absolute() {
                    let p_text = p.to_string_lossy().to_string();
                    let nfc = PathBuf::from(normalize_text_nfc(&p_text));
                    let nfd = PathBuf::from(normalize_text_nfd(&p_text));
                    if p.exists() {
                        resolved_absolute = Some(p_text);
                    } else if nfc.exists() {
                        resolved_absolute = Some(nfc.to_string_lossy().to_string());
                    } else if nfd.exists() {
                        resolved_absolute = Some(nfd.to_string_lossy().to_string());
                    } else {
                        missing_display_abs = Some(p_text);
                    }
                }
            }

            if resolved_absolute.is_none() {
                if let Some(rel) = source_path_relative_raw.as_ref() {
                    let joined = dir.join(rel);
                    let nfc_rel = normalize_relative_path(rel);
                    let nfd_rel = normalize_relative_path_nfd(rel);
                    let nfc_joined = dir.join(&nfc_rel);
                    let nfd_joined = dir.join(&nfd_rel);
                    if joined.exists() {
                        resolved_absolute = Some(joined.to_string_lossy().to_string());
                    } else if nfc_joined.exists() {
                        resolved_absolute = Some(nfc_joined.to_string_lossy().to_string());
                        take.source_path_relative = Some(nfc_rel);
                    } else if nfd_joined.exists() {
                        resolved_absolute = Some(nfd_joined.to_string_lossy().to_string());
                        take.source_path_relative = Some(nfc_rel);
                    } else if missing_display_abs.is_none() {
                        missing_display_abs = Some(joined.to_string_lossy().to_string());
                    }
                }
            }

            if resolved_absolute.is_none() {
                if let Some(sp) = source_path_raw.as_ref() {
                    let p = PathBuf::from(sp);
                    if !p.is_absolute() {
                        let nfc_rel = normalize_relative_path(sp);
                        let nfd_rel = normalize_relative_path_nfd(sp);
                        let joined = dir.join(p);
                        let nfc_joined = dir.join(&nfc_rel);
                        let nfd_joined = dir.join(&nfd_rel);
                        if joined.exists() {
                            resolved_absolute = Some(joined.to_string_lossy().to_string());
                            take.source_path_relative = Some(nfc_rel);
                        } else if nfc_joined.exists() {
                            resolved_absolute = Some(nfc_joined.to_string_lossy().to_string());
                            take.source_path_relative = Some(nfc_rel);
                        } else if nfd_joined.exists() {
                            resolved_absolute = Some(nfd_joined.to_string_lossy().to_string());
                            take.source_path_relative = Some(nfc_rel);
                        } else if missing_display_abs.is_none() {
                            missing_display_abs = Some(joined.to_string_lossy().to_string());
                        }
                    }
                }
            }

            if let Some(found) = resolved_absolute {
                take.source_path = Some(found);
                if take.source_path_relative.is_none() {
                    take.source_path_relative = source_path_relative_raw;
                }
            } else if let Some(missing_abs) = missing_display_abs {
                take.source_path = Some(missing_abs.clone());
                if take.source_path_relative.is_none() {
                    take.source_path_relative = source_path_relative_raw;
                }
                missing_files.insert(missing_abs);
            }
        }
        // Materialize the resolved active take into the in-memory projection.
        let active_take = c
            .active_take_id
            .as_deref()
            .and_then(|id| c.takes.iter().find(|t| t.id == id))
            .or_else(|| c.takes.first())
            .cloned();
        if let Some(take) = active_take {
            take.apply_to_clip(c);
        }
    }

    (tl, missing_files.into_iter().collect())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Windows canonical paths carry the verbatim prefix while the project
    /// path handed to the saver is a display path. The common prefix must
    /// still be found so a handoff copy records `media/...` (R2-04).
    #[test]
    fn relative_source_path_treats_verbatim_and_display_paths_alike() {
        assert_eq!(
            compute_relative_source_path(
                Path::new(r"\\?\D:\handoff\media\take.wav"),
                Path::new(r"D:\handoff\copy.hshp"),
            )
            .as_deref(),
            Some("media/take.wav")
        );
        assert_eq!(
            compute_relative_source_path(
                Path::new(r"D:\handoff\media\take.wav"),
                Path::new(r"\\?\D:\handoff\copy.hshp"),
            )
            .as_deref(),
            Some("media/take.wav")
        );
    }
}
