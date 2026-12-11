//! Generates the Tauri context: config, capability schemas and the Windows manifest.
//!
//! **The command list is not decoration.** Commands an application defines itself are
//! reachable from its own pages without ceremony, and that is why most Tauri projects
//! never write this. The canvas is not one of its own pages: it is served over http by
//! the child server, so it is a *remote* origin, and a remote origin reaches nothing that
//! the access-control list has not been told about. Declaring the commands here is what
//! generates the `allow-…` permissions that `capabilities/canvas.json` then grants.
//!
//! Without it the canvas loads, `window.__TAURI__` is present, the sidebar's desktop
//! group appears — and every call comes back `"shell_info not allowed. Plugin not
//! found"`. Everything looks wired and nothing works.
//!
//! The list is exactly the commands `invoke_handler!` registers, and the three capability
//! files split it by which page may call what.
//!
//! **N-WP24 adds a second precondition.** The panes page loads xterm.js from
//! `shell/vendor/`, which `node scripts/build-desktop.mjs --stage` copies out of
//! `node_modules` and which is not in the repository — the same arrangement as
//! `resources/server`, and checked here for the same reason: a build without it compiles,
//! starts, and shows an empty pane, which is a failure with no error in it. Since N-WP25
//! the same step copies the WebGL addon and bundles the grid page itself
//! (`packages/panes/web/` into `vendor/panes.js`), and all of them are checked.

fn main() {
    for file in [
        "xterm.js",
        "xterm.css",
        "addon-webgl.js",
        // N-WP25: the grid page, bundled from packages/panes/web/.
        "panes.js",
    ] {
        let path = std::path::Path::new("shell").join("vendor").join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        assert!(
            path.is_file(),
            "{} is missing: run `node scripts/build-desktop.mjs --stage` first (it copies \
             xterm.js out of node_modules and bundles the grid page for the panes page)",
            path.display()
        );
    }

    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            // The boot page's, on the application's own origin.
            "boot_state",
            "open_download_page",
            // The canvas's, over the loopback address.
            "shell_info",
            "jump_to_session",
            "get_autostart",
            "set_autostart",
            // N-WP15a: recording mode, which the settings panel reads and writes.
            "get_task_text_off",
            "set_task_text_off",
            // N-WP17a: the ssh aliases the canvas is also reading. Same panel,
            // same shape, and the same blast radius as recording mode — writing
            // either one restarts the child server.
            "get_remotes",
            "set_remotes",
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
