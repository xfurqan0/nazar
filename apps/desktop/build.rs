//! Generates the Tauri context: config, capability schemas and the Windows manifest.
//!
//! **The command list is not decoration.** Declaring the commands here is what generates
//! the `allow-…` permissions the capability files grant, one at a time, by webview label:
//! `capabilities/canvas.json` the canvas's, `capabilities/panes.json` the terminals'. The
//! list is exactly the commands `invoke_handler!` registers.
//!
//! **Two pages must be staged first**, by `node scripts/build-desktop.mjs --stage`, and are
//! not in the repository: the canvas, built from `packages/ui` into `shell/canvas/`, and the
//! panes page's xterm.js, its WebGL addon and the grid page bundled from `packages/panes`
//! into `shell/vendor/`. They are checked here because a build without them compiles,
//! starts, and shows an empty window, which is a failure with no error in it.

fn main() {
    for file in [
        "vendor/xterm.js",
        "vendor/xterm.css",
        "vendor/addon-webgl.js",
        // N-WP25: the grid page, bundled from packages/panes/web/.
        "vendor/panes.js",
        // The canvas, built from packages/ui.
        "canvas/index.html",
        "canvas/bundle.js",
        "canvas/styles.css",
    ] {
        let path = std::path::Path::new("shell").join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        assert!(
            path.is_file(),
            "{} is missing: run `node scripts/build-desktop.mjs --stage` first (it builds the \
             canvas into shell/canvas/, copies xterm.js out of node_modules and bundles the \
             grid page for the panes page)",
            path.display()
        );
    }

    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            // The canvas's, in the webview labelled `canvas` only.
            "shell_info",
            "jump_to_session",
            "get_autostart",
            "set_autostart",
            // N-WP15a: recording mode, which the settings panel reads and writes; writing it
            // restarts the data engine.
            "get_task_text_off",
            "set_task_text_off",
            // One of the two links the page shows, by name (`opener.rs`).
            "open_link",
            // The data engine's answers, which replaced the old server's event stream and
            // history routes (`data.rs`).
            "state_subscribe",
            "state_next",
            "history_list",
            "history_ids",
            "history_open",
            // N-WP26: the terminals module's three switches and its view, and the canvas's
            // tabs with the active one — data only. None of the three opens, feeds or reads
            // a terminal; the canvas can change what a terminal the person opens will start
            // and where, and nothing more (`switches.rs`).
            "get_panes",
            "set_panes",
            "set_tabs",
            // N-WP27: the canvas's live, local sessions — data the link is computed from —
            // and *show this pane*, which makes the grid show and focus the pane a session
            // it names runs in. Neither opens, feeds, reads, resizes or closes a terminal,
            // and the canvas never learns a terminal's id (`links.rs`).
            "set_sessions",
            "show_in_panes",
            // N-WP24: the panes page's, on the application's own origin and only in the
            // webview labelled `panes` (`capabilities/panes.json`). Every one of them
            // starts, feeds or ends a process, which is why no other capability may name
            // them — `panes.rs` has the test that says so.
            "pane_open",
            "pane_write",
            "pane_resize",
            "pane_close",
            // N-WP25: bytes as they are (xterm.js's mouse reports), and the acknowledgement
            // of parsed output that a terminal's reader waits on.
            "pane_write_bytes",
            "pane_ack",
            // N-WP26: the page's tabs and view, and its own view control.
            "pane_context",
            "pane_set_view",
            // N-WP28: a tab's arrangement brought back as slots (never folders), the
            // arrangement the page proposes after a finished change, and the answer to the
            // question a quit asks before it ends an agent.
            "pane_restore",
            "pane_arrange",
            "pane_answer",
        ]),
    ))
    .expect("failed to build the Tauri context");
}
