//! Generates the probe's Tauri context. The command list is declared so that tauri-build
//! writes an `allow-…` permission for each one, which is what lets the capability files
//! grant a command to one webview and withhold it from another — the very thing probes A
//! and B measure. Without it every local page reaches every command.

fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "report",
            "probe_info",
            "privileged",
            "privileged_window_scoped",
            "canvas_ping",
            "pty_open",
            "pty_write",
            "pty_resize",
            "pty_close",
            "pty_stats",
        ]),
    ))
    .expect("failed to build the Tauri context");
}
