// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
fn sanitize_gtk_modules_for_appimage() {
    // Some Linux environments inject xapp-gtk3-module globally, but the module
    // is optional and may be unavailable in AppImage runtime.
    if std::env::var_os("APPIMAGE").is_none() {
        return;
    }

    let raw = std::env::var("GTK_MODULES").unwrap_or_default();
    let filtered = raw
        .split(':')
        .map(str::trim)
        .filter(|m| !m.is_empty() && *m != "xapp-gtk3-module")
        .collect::<Vec<_>>()
        .join(":");

    std::env::set_var("GTK_MODULES", filtered);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Packaging probes the actual Tauri mode without creating a WebView, loading
    // models, migrating a profile or relying on the Cargo profile name.
    if args.iter().any(|arg| arg == "--print-build-info") {
        println!(
            "{}",
            serde_json::json!({
                "product": "HiFiShifter",
                "version": env!("CARGO_PKG_VERSION"),
                "ui_source": if tauri::is_dev() { "dev_server" } else { "embedded" },
                "custom_protocol": !tauri::is_dev(),
                "debug_assertions": cfg!(debug_assertions),
            "mcp_authentication": "none",
            })
        );
        return;
    }

    #[cfg(target_os = "linux")]
    sanitize_gtk_modules_for_appimage();

    // One-time layout migration of the user-level directories. It must run before logging
    // is initialised: `init_logging` creates the new log directory, and the migration never
    // merges when both old and new roots exist, so the old logs would be stuck forever.
    let layout = backend_lib::app_paths_migrate::ensure_layout_v2();

    // Logging init (stderr logger + panic hook + stderr-to-file tee): `--log-file=<path>`
    // picks a file, `--log-file=-` disables it, default is the platform log directory.
    backend_lib::logging::init_logging(backend_lib::logging::choice_from_args(&args), &args);

    // The migration ran before logging, so its outcome must be recorded here.
    layout.log_summary("app");

    // Headless stdio -> Streamable HTTP bridge for stdio-only MCP clients:
    // `HiFiShifter --mcp-stdio [--mcp-url=http://127.0.0.1:39393/mcp] [--mcp-project=...]`
    if args.iter().any(|a| a == "--mcp-stdio") {
        if let Err(e) = backend_lib::run_mcp_stdio_cli(&args) {
            log::error!("mcp-stdio bridge error: {e}");
            std::process::exit(1);
        }
        return;
    }

    // CLI diagnostics: `HiFiShifter --benchmark` runs the inference-device
    // benchmark and prints the JSON result, then exits.  Useful for
    // debugging GPU/CoreML issues from a terminal without opening the GUI.
    // The JSON result goes to stdout (not through the tee) for scripts to parse.
    if args.iter().any(|a| a == "--benchmark" || a == "--diagnose") {
        match backend_lib::run_vocoder_benchmark_cli() {
            Ok(json) => {
                println!("{json}");
                std::process::exit(0);
            }
            Err(e) => {
                log::error!("benchmark failed: {e}");
                std::process::exit(1);
            }
        }
    }

    // Linux: translate the escape switches into GTK/WebKit env vars and log the session and
    // EGL state. Must run before run(): GDK_BACKEND has no effect once GTK is initialised.
    #[cfg(target_os = "linux")]
    backend_lib::linux_desktop::prepare();

    backend_lib::run()
}
