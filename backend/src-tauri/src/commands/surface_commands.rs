// Moved out of the commands.rs facade by domain: the command wrappers are unchanged;
// the implementation stays in commands/surface.rs.

/// Capability profile of the current surface (form factor). One command rather than several
/// predicates; no panic guard; needs `app` for the real `WindowInsets`. Rationale:
/// docs/backend/src-tauri/commands/surface_commands.md.
#[tauri::command(rename_all = "camelCase")]
pub async fn get_surface_profile(app: tauri::AppHandle) -> crate::platform::SurfaceProfile {
    // Async + blocking pool: the native bridge blocks the calling thread on the main thread,
    // so a sync command (already on the main thread) would wait for itself. See the thread
    // constraints in `platform::native`.
    tauri::async_runtime::spawn_blocking(move || crate::platform::profile(&app))
        .await
        .unwrap_or_else(|error| {
            log::error!("get_surface_profile join failed: {error}");
            crate::platform::profile_fallback()
        })
}

/// Safe-area insets of the current window (CSS px). Kept apart from `get_surface_profile`
/// because insets change on rotation / split screen / foldable unfolding.
#[tauri::command(rename_all = "camelCase")]
pub async fn get_surface_insets(app: tauri::AppHandle) -> crate::platform::native::Insets {
    tauri::async_runtime::spawn_blocking(move || crate::platform::native::insets(&app))
        .await
        .unwrap_or_default()
}

/// Switches status/navigation bar icon brightness to match the app theme. Driven by the
/// frontend: the app theme is independent of the system night mode, and only the WebView knows it.
#[tauri::command(rename_all = "camelCase")]
pub async fn set_system_bars(app: tauri::AppHandle, dark: bool) {
    // As in `get_surface_profile`: the native bridge cannot be called on the main thread.
    let _ = tauri::async_runtime::spawn_blocking(move || {
        crate::platform::native::set_system_bars(&app, dark);
    })
    .await;
}
