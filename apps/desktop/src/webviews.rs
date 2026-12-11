//! The main window and the webviews inside it (N-WP24).
//!
//! ```text
//!   Windows: window "main"             panes off (the default)     panes on (--panes, debug)
//!     ├─ webview "canvas"              the whole window            the left half
//!     │    boot page → http://127.0.0.1:<port>/
//!     └─ webview "panes"               not created at all          the right half
//!          shell/panes.html
//!
//!   Linux, macOS: one webview window "canvas", exactly as before N-WP24
//! ```
//!
//! **Why two webviews and not one page framing the other.** N-WP22 measured both. A local
//! page framing the canvas is refused by the server's own `frame-ancestors 'none'`, gets
//! its `localStorage` partitioned away from the arrangement N-WP9 kept, and loses Tauri's
//! IPC everywhere but Windows. Two child webviews keep the canvas exactly the page it was.
//!
//! **Why the labels matter more than the layout.** Commands are granted by webview label
//! (`capabilities/*.json`): `canvas` gets the boot page's two and the canvas's eight,
//! `panes` gets the four terminal commands, and nothing is granted by window — N-WP22
//! measured a window-scoped grant reaching every webview in the window.
//!
//! **Why only Windows has two.** Child webviews need Tauri's `unstable` feature, and the
//! feature changes the canvas's window too: with it on, Tauri builds even a plain
//! `WebviewWindow` as a child webview, panes or no panes. The terminals are Windows-only
//! until N-WP29, so the feature is turned on for Windows alone (`Cargo.toml`), and the
//! Linux and macOS builds — which are released — keep the window they had, unmeasured
//! change and all left out. Their one difference is the label: the window is built from
//! the same `tauri.conf.json` entry and called `canvas`, so the capabilities name one
//! webview on every platform.
//!
//! **What `unstable` changed for the canvas on Windows, panes on or off.** Three things
//! differ for a child webview, read from wry 0.55's sources, and this module puts each
//! back:
//!
//! 1. **Size.** A window's own webview filled it on every resize. A child keeps the bounds
//!    it was given. With panes off the canvas is created with `auto_resize`, which is the
//!    proportional resize Tauri gave the old webview; with panes on, the split is
//!    re-applied on every `Resized` (N-WP22: 8–14 ms).
//! 2. **Keyboard focus after Alt+Tab.** wry forwards a window's `WM_SETFOCUS` to its own
//!    webview and not to child webviews, so after switching back to Nazar nothing would
//!    have the keyboard until a click. With panes off the canvas is given it back on
//!    `Focused(true)`. With panes on there are two candidates, and remembering which one
//!    the user was in is N-WP26's — its acceptance includes the test N-WP22 could not run.
//! 3. **Position.** wry tells a window's own webview when the window moves
//!    (`NotifyParentWindowPositionChanged`, which WebView2 needs for popups and
//!    accessibility) and does not tell child webviews. Every webview here is told on
//!    `Moved`.
//!
//! The window itself is still declared in `tauri.conf.json`, with `"create": false`, so
//! its size, minimum size, title and visibility stay where they always were; this module
//! builds it from that entry.

use nazar_shell::panes::canvas_may_navigate;
use tauri::{App, Url};

pub use platform::{build, canvas, main_window};

/// The label of the window in `tauri.conf.json`, and of the window on Windows.
pub const MAIN_WINDOW: &str = "main";

/// The canvas's webview: the boot page, then the canvas. `capabilities/default.json` and
/// `capabilities/canvas.json` name it.
pub const CANVAS: &str = "canvas";

/// The terminals' webview. `capabilities/panes.json` names it, and nothing else does.
pub const PANES: &str = "panes";

/// Whether the panes page exists, and where it sits. Only a debug build ever asks for
/// anything but `Off` (`main.rs`, `panes_layout`); N-WP26's two views replace the other
/// two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanesLayout {
    /// No panes page: the canvas fills the window, as it always did.
    Off,
    /// `--panes`: the canvas on the left half, the panes page on the right (N-WP24).
    Beside,
    /// `--panes-alone`: the panes page over the whole window and the canvas's webview
    /// hidden — the grid at full width, which N-WP25's acceptance needs for twelve
    /// terminals on one 1080p screen. N-WP22 measured the same arrangement as `hide()`
    /// and a bounds change.
    Alone,
}

/// The window's entry in `tauri.conf.json`.
fn main_config(app: &App) -> tauri::Result<tauri::utils::config::WindowConfig> {
    app.config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW)
        .cloned()
        .ok_or(tauri::Error::WindowNotFound)
}

fn canvas_may_navigate_to(url: &Url) -> bool {
    canvas_may_navigate(url.scheme(), url.host_str(), url.path())
}

/// Ask a rule, and say so on the console when it refuses: a navigation that silently does
/// nothing is a bug report with no evidence in it.
fn allowed(url: &Url, rule: fn(&Url) -> bool) -> bool {
    let allowed = rule(url);
    if !allowed {
        eprintln!("nazar-desktop: refused to navigate a webview to {url}");
    }
    allowed
}

/* ------------------------------------------------------------------ *
 * Windows: one window, one or two child webviews
 * ------------------------------------------------------------------ */

#[cfg(windows)]
mod platform {
    use nazar_shell::panes::panes_may_navigate;
    use tauri::webview::{PageLoadEvent, WebviewBuilder};
    use tauri::window::WindowBuilder;
    use tauri::{
        App, AppHandle, Manager, PhysicalPosition, PhysicalSize, Rect, Url, Webview, WebviewUrl,
        Window, WindowEvent,
    };

    use super::{
        CANVAS, MAIN_WINDOW, PANES, PanesLayout, allowed, canvas_may_navigate_to, main_config,
    };

    /// The panes page, from the shell's own assets.
    const PANES_PAGE: &str = "panes.html";

    /// Build the main window, the canvas's webview in it, and — only when asked — the
    /// panes page beside it or over it.
    pub fn build(app: &App, layout: PanesLayout) -> tauri::Result<()> {
        let window = WindowBuilder::from_config(app, &main_config(app)?)?.build()?;
        let size = window.inner_size()?;
        let panes = layout != PanesLayout::Off;

        let canvas = WebviewBuilder::new(CANVAS, WebviewUrl::App("index.html".into()))
            .on_navigation(|url| allowed(url, canvas_may_navigate_to));

        if panes {
            let (left, right) = bounds(layout, size);
            let canvas = window.add_child(canvas, left.0, left.1)?;
            if layout == PanesLayout::Alone {
                // Kept, and only hidden: the boot sequence still navigates it to the
                // canvas, and the tray's reload still reloads it.
                canvas.hide()?;
            }
            window.add_child(
                WebviewBuilder::new(PANES, WebviewUrl::App(PANES_PAGE.into()))
                    .on_navigation(|url| allowed(url, panes_may_navigate_to))
                    // A reload — F5 inside the pane, or a crash the webview recovered from —
                    // leaves every terminal it opened without a page: their channels
                    // belonged to the page that is gone. So the terminals go with it, rather
                    // than run on with nobody able to see, type into or close them. N-WP28
                    // decides what a restart brings back; until then a terminal lives exactly
                    // as long as the page that opened it.
                    .on_page_load(|webview, payload| {
                        if payload.event() == PageLoadEvent::Started {
                            crate::panes::close_all(webview.app_handle());
                        }
                    }),
                right.0,
                right.1,
            )?;
        } else {
            // The same proportional resize Tauri gave the window's own webview before the
            // `unstable` feature turned it into a child.
            window.add_child(canvas.auto_resize(), PhysicalPosition::new(0, 0), size)?;
        }

        let handle = window.clone();
        window.on_window_event(move |event| match event {
            WindowEvent::Resized(size) if panes => lay_out(&handle, layout, *size),
            WindowEvent::Focused(true) if !panes => {
                if let Some(canvas) = handle.app_handle().get_webview(CANVAS) {
                    let _ = canvas.set_focus();
                }
            }
            WindowEvent::Moved(_) => {
                for webview in handle.webviews() {
                    tell_it_moved(&webview);
                }
            }
            _ => {}
        });
        Ok(())
    }

    /// The canvas's webview.
    #[must_use]
    pub fn canvas(app: &AppHandle) -> Option<Webview> {
        app.get_webview(CANVAS)
    }

    /// The main window.
    #[must_use]
    pub fn main_window(app: &AppHandle) -> Option<Window> {
        app.get_window(MAIN_WINDOW)
    }

    fn panes_may_navigate_to(url: &Url) -> bool {
        panes_may_navigate(url.scheme(), url.host_str())
    }

    /// Where a webview sits in the window, and how large it is.
    type Bounds = (PhysicalPosition<i32>, PhysicalSize<u32>);

    /// The fixed split: the canvas on the left, the panes on the right, in whole pixels so
    /// the two meet with no gap and no overlap. N-WP26 replaces it with the two views.
    fn split(size: PhysicalSize<u32>) -> (Bounds, Bounds) {
        let left = size.width / 2;
        (
            (
                PhysicalPosition::new(0, 0),
                PhysicalSize::new(left, size.height),
            ),
            (
                PhysicalPosition::new(i32::try_from(left).unwrap_or(i32::MAX), 0),
                PhysicalSize::new(size.width - left, size.height),
            ),
        )
    }

    /// Where the canvas and the panes page go: the split, or — `--panes-alone` — the
    /// whole window for the panes page and the same for the hidden canvas, so that showing
    /// it again later would need no bounds of its own.
    fn bounds(layout: PanesLayout, size: PhysicalSize<u32>) -> (Bounds, Bounds) {
        if layout == PanesLayout::Alone {
            let whole = (PhysicalPosition::new(0, 0), size);
            return (whole, whole);
        }
        split(size)
    }

    /// Re-apply the split. A minimised window reports a size of nothing, and is left alone
    /// so that restoring it does not start from two empty webviews.
    fn lay_out(window: &Window, layout: PanesLayout, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        let (left, right) = bounds(layout, size);
        let app = window.app_handle();
        for (label, (position, size)) in [(CANVAS, left), (PANES, right)] {
            if let Some(webview) = app.get_webview(label) {
                let _ = webview.set_bounds(Rect {
                    position: position.into(),
                    size: size.into(),
                });
            }
        }
    }

    /// The third fix in the module note: tell WebView2 its window moved, as wry does for a
    /// window's own webview.
    fn tell_it_moved(webview: &Webview) {
        let _ = webview.with_webview(|platform| {
            // SAFETY: the controller is the live one wry holds for this webview, the call
            // takes no arguments, and `with_webview` runs it on the thread that owns it.
            unsafe {
                let _ = platform.controller().NotifyParentWindowPositionChanged();
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_split_tiles_the_window_with_no_gap_and_no_overlap() {
            for (width, height) in [(1240, 820), (1241, 820), (640, 420), (1, 1), (3841, 2160)] {
                let ((lp, ls), (rp, rs)) = split(PhysicalSize::new(width, height));
                assert_eq!(lp, PhysicalPosition::new(0, 0));
                assert_eq!(
                    i64::from(lp.x) + i64::from(ls.width),
                    i64::from(rp.x),
                    "{width}"
                );
                assert_eq!(ls.width + rs.width, width, "{width}");
                assert_eq!((ls.height, rs.height), (height, height));
            }
        }

        #[test]
        fn alone_the_panes_page_has_the_whole_window() {
            let size = PhysicalSize::new(1920, 1080);
            let (canvas, panes) = bounds(PanesLayout::Alone, size);
            assert_eq!(panes, (PhysicalPosition::new(0, 0), size));
            assert_eq!(canvas, panes, "the hidden canvas keeps the window's bounds");
            assert_eq!(bounds(PanesLayout::Beside, size), split(size));
        }
    }
}

/* ------------------------------------------------------------------ *
 * Linux and macOS: the one webview window they always had
 * ------------------------------------------------------------------ */

#[cfg(not(windows))]
mod platform {
    use tauri::{App, AppHandle, Manager, WebviewWindow, WebviewWindowBuilder};

    use super::{CANVAS, PanesLayout, allowed, canvas_may_navigate_to, main_config};

    /// Build the window `tauri.conf.json` declares, as Tauri used to, under the label the
    /// capabilities name. `--panes` is not honoured here: the terminals are Windows-only
    /// until N-WP29.
    pub fn build(app: &App, _panes: PanesLayout) -> tauri::Result<()> {
        let mut config = main_config(app)?;
        config.label = CANVAS.to_owned();
        WebviewWindowBuilder::from_config(app, &config)?
            .on_navigation(|url| allowed(url, canvas_may_navigate_to))
            .build()?;
        Ok(())
    }

    /// The canvas, which here is the window's own webview.
    #[must_use]
    pub fn canvas(app: &AppHandle) -> Option<WebviewWindow> {
        app.get_webview_window(CANVAS)
    }

    /// The window, which here is the canvas's.
    #[must_use]
    pub fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
        app.get_webview_window(CANVAS)
    }
}
