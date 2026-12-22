//! The other half of the GUI: file dialogs, reveal in file manager, open with default app.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/platform_services.md

// Only the Linux half uses this; the macOS implementation imports its own (see `mod macos`),
// otherwise this would be a dead import on macOS.
#[cfg(all(unix, not(target_os = "macos")))]
use std::path::PathBuf;

/// Upper bound for waiting on the external program (`xdg-open`); a broken one must not hang the
/// host UI thread.
#[cfg(all(unix, not(target_os = "macos")))]
const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

// ───────────────────────────── Linux ─────────────────────────────

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn pick_directory() -> Result<Option<PathBuf>, String> {
    let dialog = gtk::FileChooserNative::new(
        Some("Choose a folder"),
        None::<&gtk::Window>,
        gtk::FileChooserAction::SelectFolder,
        Some("Select"),
        Some("Cancel"),
    );
    Ok(run_dialog(&dialog))
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn pick_open_path(
    file_type: &hifishifter_kernel::file_types::FileType,
) -> Result<Option<PathBuf>, String> {
    use gtk::prelude::*;
    if !file_type.is_usable() {
        return Err("file dialog filter has no usable extension".into());
    }
    let dialog = gtk::FileChooserNative::new(
        Some(file_type.name()),
        None::<&gtk::Window>,
        gtk::FileChooserAction::Open,
        Some("Open"),
        Some("Cancel"),
    );
    dialog.add_filter(gtk_filter(file_type));
    Ok(run_dialog(&dialog))
}

/// Hands one vocabulary entry to GTK; name and patterns are taken separately so the dropdown shows
/// the type name ("MIDI File"), not a wildcard.
#[cfg(all(unix, not(target_os = "macos")))]
fn gtk_filter(file_type: &hifishifter_kernel::file_types::FileType) -> gtk::FileFilter {
    // Only inherent `FileFilter` methods are used; importing the prelude would be an unused import
    // on aarch64 builds.
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(file_type.name()));
    for pattern in file_type.patterns() {
        filter.add_pattern(&pattern);
    }
    filter
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn pick_save_path(
    file_name: &str,
    file_type: &hifishifter_kernel::file_types::FileType,
) -> Result<Option<PathBuf>, String> {
    use gtk::prelude::*;
    if !file_type.is_usable() {
        return Err("file dialog filter has no usable extension".into());
    }
    let dialog = gtk::FileChooserNative::new(
        Some(file_type.name()),
        None::<&gtk::Window>,
        gtk::FileChooserAction::Save,
        Some("Save"),
        Some("Cancel"),
    );
    dialog.set_current_name(file_name);
    dialog.set_do_overwrite_confirmation(true);
    dialog.add_filter(gtk_filter(file_type));
    Ok(run_dialog(&dialog))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn run_dialog(dialog: &gtk::FileChooserNative) -> Option<PathBuf> {
    use gtk::prelude::*;
    // `run()` is synchronous modal (a nested main loop). Not the async `response` signal: the
    // command is request-response and async would need a state machine per dialog for no gain.
    let response = dialog.run();
    dialog.destroy();
    if response == gtk::ResponseType::Accept {
        dialog.filename()
    } else {
        None
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn reveal_directory(path: &std::path::Path) -> Result<(), String> {
    run_command("xdg-open", path)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn open_with_default_app(path: &std::path::Path) -> Result<(), String> {
    run_command("xdg-open", path)
}

/// `spawn` + `wait` with a timeout: without `wait` a zombie process remains, without a timeout the
/// host UI thread can hang.
#[cfg(all(unix, not(target_os = "macos")))]
fn run_command(program: &str, argument: &std::path::Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(program)
        .arg(argument)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not run {program}: {error}"))?;
    let deadline = std::time::Instant::now() + COMMAND_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!("{program} exited with {status}"))
                }
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{program} did not return in time"));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

// ───────────────────────────── macOS ─────────────────────────────

#[cfg(target_os = "macos")]
mod macos {
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel, NSSavePanel, NSWorkspace};
    use objc2_foundation::{MainThreadMarker, NSArray, NSString, NSURL};
    use std::path::{Path, PathBuf};

    /// Dialogs on this platform must be on the main thread: `runModal` starts an `NSApplication`
    /// modal session.
    fn main_thread() -> Result<MainThreadMarker, String> {
        MainThreadMarker::new()
            .ok_or_else(|| "file dialogs must be opened on the main thread".to_string())
    }

    /// Shared extension filter. Uses the deprecated `setAllowedFileTypes` because the new API
    /// needs `UTType` and would pull `objc2-uniform-type-identifiers` into the dependency tree;
    /// the old one still works on macOS 12+.
    #[allow(deprecated)]
    fn apply_filter(panel: &NSSavePanel, file_type: &hifishifter_kernel::file_types::FileType) {
        let types = NSArray::from_retained_slice(
            &file_type
                .extensions()
                .iter()
                .map(|extension| NSString::from_str(extension))
                .collect::<Vec<_>>(),
        );
        panel.setAllowedFileTypes(Some(&types));
    }

    fn path_of(url: Option<objc2::rc::Retained<NSURL>>) -> Option<PathBuf> {
        let url = url?;
        let path = url.path()?;
        Some(PathBuf::from(path.to_string()))
    }

    pub(crate) fn pick_directory() -> Result<Option<PathBuf>, String> {
        let marker = main_thread()?;
        let panel = NSOpenPanel::openPanel(marker);
        panel.setCanChooseFiles(false);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(false);
        panel.setCanCreateDirectories(true);
        if panel.runModal() != NSModalResponseOK {
            return Ok(None);
        }
        Ok(path_of(panel.URL()))
    }

    pub(crate) fn pick_open_path(
        file_type: &hifishifter_kernel::file_types::FileType,
    ) -> Result<Option<PathBuf>, String> {
        let marker = main_thread()?;
        if !file_type.is_usable() {
            return Err("file dialog filter has no usable extension".into());
        }
        let panel = NSOpenPanel::openPanel(marker);
        panel.setTitle(Some(&NSString::from_str(file_type.name())));
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        apply_filter(&panel, file_type);
        if panel.runModal() != NSModalResponseOK {
            return Ok(None);
        }
        Ok(path_of(panel.URL()))
    }

    pub(crate) fn pick_save_path(
        file_name: &str,
        file_type: &hifishifter_kernel::file_types::FileType,
    ) -> Result<Option<PathBuf>, String> {
        let marker = main_thread()?;
        if !file_type.is_usable() {
            return Err("file dialog filter has no usable extension".into());
        }
        let panel = NSSavePanel::savePanel(marker);
        // Aligned with the other platforms: the title is the type name, not the default "Save".
        panel.setTitle(Some(&NSString::from_str(file_type.name())));
        panel.setNameFieldStringValue(&NSString::from_str(file_name));
        panel.setCanCreateDirectories(true);
        apply_filter(&panel, file_type);
        if panel.runModal() != NSModalResponseOK {
            return Ok(None);
        }
        Ok(path_of(panel.URL()))
    }

    pub(crate) fn reveal_directory(path: &Path) -> Result<(), String> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let urls = NSArray::from_retained_slice(&[url]);
        NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
        Ok(())
    }

    pub(crate) fn open_with_default_app(path: &Path) -> Result<(), String> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        if NSWorkspace::sharedWorkspace().openURL(&url) {
            Ok(())
        } else {
            Err(format!("no application can open {}", path.display()))
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use macos::{
    open_with_default_app, pick_directory, pick_open_path, pick_save_path, reveal_directory,
};
