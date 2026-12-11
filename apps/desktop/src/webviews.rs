//! The main window and the webviews inside it (N-WP24, N-WP26).
//!
//! ```text
//!   Windows: window "main"           module off (the default)    module on: one of three views
//!     ├─ webview "canvas"            the whole window            canvas · left half · hidden
//!     │    boot page → http://127.0.0.1:<port>/
//!     └─ webview "panes"             not created at all          hidden · right half · whole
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
//! (`capabilities/*.json`): `canvas` gets the boot page's two and the canvas's own,
//! `panes` gets the terminal commands, and nothing is granted by window — N-WP22 measured a
//! window-scoped grant reaching every webview in the window.
//!
//! **The module's switch and the three views (N-WP26).** The panes webview exists exactly
//! while the module is on (`switches.rs`): it is created when the switch goes on, without a
//! restart, and closed when it goes off. While it exists the window shows one of three
//! views — the canvas alone, the two side by side, the grid alone — and a webview the view
//! does not show is **hidden and left where it was**: the grid hidden behind the canvas
//! keeps its box, so no pseudo-terminal is resized by the switch, and its terminals keep
//! running.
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
//! **What `unstable` changed for the canvas on Windows, and what puts it back.** Three
//! things differ for a child webview, read from wry 0.55's sources:
//!
//! 1. **Size.** A window's own webview filled it on every resize. A child keeps the bounds
//!    it was given. With the module off the canvas is given `auto_resize`, which is the
//!    proportional resize Tauri gave the old webview; with it on, the view is re-applied on
//!    every `Resized` (N-WP22: 8–14 ms), and `auto_resize` is turned off and on with it.
//! 2. **Keyboard focus after Alt+Tab.** wry forwards a window's `WM_SETFOCUS` to its own
//!    webview and not to child webviews, so after switching back to Nazar nothing would
//!    have the keyboard until a click. Each webview's WebView2 controller reports when it
//!    takes the keyboard and when it loses it (`GotFocus`, `LostFocus`), so the shell knows
//!    which one holds it and which held it last (`nazar_shell::views::Keyboard`), and
//!    `Focused(true)` gives it back — to the last one, or, in a view that shows only one,
//!    to that one — **only when neither holds it**: Tauri reports a child webview taking the
//!    keyboard as `Focused(true)` too, and answering that by focusing it again looped. A
//!    view switch or a jump moves the keyboard **only while the window is the foreground
//!    window**, so it never takes the foreground from another application.
//! 3. **Position.** wry tells a window's own webview when the window moves
//!    (`NotifyParentWindowPositionChanged`, which WebView2 needs for popups and
//!    accessibility) and does not tell child webviews. Every webview here is told on
//!    `Moved`.
//!
//! The window itself is still declared in `tauri.conf.json`, with `"create": false`, so
//! its size, minimum size, title and visibility stay where they always were; this module
//! builds it from that entry.

use std::sync::atomic::{AtomicU32, Ordering};

use nazar_shell::panes::{UrlParts, canvas_may_navigate, is_canvas_origin};
use tauri::{AppHandle, Manager, Url, Webview};

pub use platform::{build, canvas, close_panes, focus_panes, main_window, open_panes, show_view};

/// The label of the window in `tauri.conf.json`, and of the window on Windows.
pub const MAIN_WINDOW: &str = "main";

/// The canvas's webview: the boot page, then the canvas. `capabilities/default.json` and
/// `capabilities/canvas.json` name it.
pub const CANVAS: &str = "canvas";

/// The terminals' webview. `capabilities/panes.json` names it, and nothing else does.
pub const PANES: &str = "panes";

/// The window's entry in `tauri.conf.json`.
fn main_config(app: &tauri::App) -> tauri::Result<tauri::utils::config::WindowConfig> {
    app.config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW)
        .cloned()
        .ok_or(tauri::Error::WindowNotFound)
}

/* ------------------------------------------------------------------ *
 * The canvas's origin, exactly (N-WP26s)
 * ------------------------------------------------------------------ */

/// The port of the canvas server this shell started or adopted, or none — before the first
/// one is up, and while one is being restarted.
///
/// **Why the shell keeps it.** `capabilities/canvas.json` grants the canvas's commands to
/// `http://127.0.0.1:*`: the port is only known at run time, and Tauri 2.11 can add a
/// capability at run time but never take one away, while the port can change at run time —
/// a restart for recording mode or the ssh aliases takes another one when the stored port
/// is taken. So the pattern stays wide, and the exact origin is enforced here twice: the
/// canvas's webview navigates nowhere else (`canvas_may_navigate`), and every canvas command
/// checks the calling page's address against it (`switches::from_canvas`).
#[derive(Default)]
pub struct CanvasOrigin(AtomicU32);

/// The server is up on `port`, or — `None` — it is gone or being restarted. Called before
/// the canvas's webview is sent there.
pub fn set_canvas_port(app: &AppHandle, port: Option<u16>) {
    if let Some(origin) = app.try_state::<CanvasOrigin>() {
        origin.0.store(port.map_or(0, u32::from), Ordering::SeqCst);
    }
}

/// The canvas server's port now, if there is one.
#[must_use]
pub fn canvas_port(app: &AppHandle) -> Option<u16> {
    let port = app.try_state::<CanvasOrigin>()?.0.load(Ordering::SeqCst);
    u16::try_from(port).ok().filter(|port| *port != 0)
}

/// The address the canvas is shown from: built from the port, never taken from what the
/// server printed, so the rule and the navigation cannot disagree about the host.
#[must_use]
pub fn canvas_url(port: u16) -> String {
    format!("http://{}:{port}/", nazar_shell::panes::CANVAS_HOST)
}

/// A URL's parts, as the navigation rules read them.
fn parts(url: &Url) -> UrlParts<'_> {
    UrlParts {
        scheme: url.scheme(),
        host: url.host_str(),
        port: url.port_or_known_default(),
        path: url.path(),
        has_credentials: !url.username().is_empty() || url.password().is_some(),
    }
}

/// Whether `url` is the canvas this shell serves, exactly.
#[must_use]
pub fn is_canvas_url(app: &AppHandle, url: &Url) -> bool {
    is_canvas_origin(&parts(url), canvas_port(app))
}

/// The second lock on every canvas command: the calling webview is the canvas's, and the
/// page in it is on the canvas server's exact origin — not another local server's page that
/// found its way into the webview, whatever a capability file says.
pub fn from_canvas_page(webview: &Webview) -> Result<(), String> {
    if webview.label() != CANVAS {
        return Err(format!(
            "this command is the canvas's, not \"{}\"'s",
            webview.label()
        ));
    }
    let url = webview
        .url()
        .map_err(|_| "the calling page's address could not be read".to_owned())?;
    if is_canvas_url(webview.app_handle(), &url) {
        Ok(())
    } else {
        Err("this command answers the canvas this application serves, and no other page".into())
    }
}

/// A debug build's way to let the canvas's webview go anywhere, so the acceptance can put
/// another server's page in it and show that page is refused every canvas command anyway
/// (N-WP26s). **Read only by a debug build**; a release build never looks at it.
pub const UNLOCK_NAVIGATION_VAR: &str = "NAZAR_ACCEPTANCE_CANVAS_GOES_ANYWHERE";

fn navigation_unlocked() -> bool {
    cfg!(debug_assertions)
        && std::env::var_os(UNLOCK_NAVIGATION_VAR).is_some_and(|value| value == "1")
}

fn canvas_may_navigate_to(app: &AppHandle, url: &Url) -> bool {
    if navigation_unlocked() {
        eprintln!("nazar-desktop: the canvas's navigation rule is off for this debug run");
        return true;
    }
    canvas_may_navigate(&parts(url), canvas_port(app))
}

/// Ask a rule, and say so on the console when it refuses: a navigation that silently does
/// nothing is a bug report with no evidence in it.
fn allowed(url: &Url, rule: impl Fn(&Url) -> bool) -> bool {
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
    use nazar_shell::views::{Bounds, Pane, PaneView, placement};
    use tauri::webview::{PageLoadEvent, WebviewBuilder};
    use tauri::window::WindowBuilder;
    use tauri::{
        App, AppHandle, Manager, PhysicalPosition, PhysicalSize, Rect, Url, Webview, WebviewUrl,
        Window, WindowEvent,
    };

    use super::{CANVAS, MAIN_WINDOW, PANES, allowed, canvas_may_navigate_to, main_config};
    use crate::switches::{Runtime, Switches, label};

    /// N-WP26s: turn off the keys WebView2 keeps for a browser — F5 and Ctrl+R reload,
    /// Ctrl+F find, Ctrl+P print, zoom, DevTools — in the panes page. A reload there ends
    /// every terminal (its output channels belonged to the page that went), and a terminal is
    /// where F5 belongs to the program. Editing keys — Ctrl+C, Ctrl+V, Ctrl+A — are not
    /// browser keys and keep working; the page's own Ctrl+Shift shortcuts are the page's.
    /// Tauri 2.11 has no builder option for it, so it is WebView2's own setting.
    fn browser_keys_off(webview: &Webview) {
        let _ = webview.with_webview(|platform| {
            // SAFETY: the controller is the live one wry holds for this webview, and
            // `with_webview` runs this on the thread that owns it. Every call is checked.
            let done = unsafe {
                platform
                    .controller()
                    .CoreWebView2()
                    .and_then(|core| core.Settings())
                    .and_then(|settings| {
                        windows_core::Interface::cast::<
                            webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3,
                        >(&settings)
                    })
                    .and_then(|settings| {
                        settings.SetAreBrowserAcceleratorKeysEnabled(false)?;
                        let mut on = windows_core::BOOL::default();
                        settings.AreBrowserAcceleratorKeysEnabled(&mut on)?;
                        Ok(on.as_bool())
                    })
            };
            if cfg!(debug_assertions) {
                eprintln!(
                    "nazar-desktop: the panes page's browser keys: {}",
                    match done {
                        Ok(false) => "off",
                        Ok(true) => "still on",
                        Err(_) => "could not be turned off",
                    }
                );
            }
        });
    }

    /// The panes page, from the shell's own assets.
    const PANES_PAGE: &str = "panes.html";

    /// Build the main window, the canvas's webview in it, and — only when the module is
    /// on — the panes page, in the view this run starts with.
    pub fn build(app: &App, runtime: Runtime) -> tauri::Result<()> {
        let window = WindowBuilder::from_config(app, &main_config(app)?)?.build()?;
        let size = window.inner_size()?;

        let handle = app.handle().clone();
        let builder = WebviewBuilder::new(CANVAS, WebviewUrl::App("index.html".into()))
            .on_navigation(move |url| allowed(url, |url| canvas_may_navigate_to(&handle, url)));
        let canvas = if runtime.enabled {
            window.add_child(builder, PhysicalPosition::new(0, 0), size)?
        } else {
            // The same proportional resize Tauri gave the window's own webview before the
            // `unstable` feature turned it into a child.
            window.add_child(builder.auto_resize(), PhysicalPosition::new(0, 0), size)?
        };
        watch_focus(&canvas, Pane::Canvas);
        if runtime.enabled {
            add_panes(&window, size)?;
            lay_out(&window, runtime.view, size);
        }

        let handle = window.clone();
        window.on_window_event(move |event| match event {
            WindowEvent::Resized(size) => {
                let app = handle.app_handle();
                if let Some(view) = app
                    .try_state::<Switches>()
                    .and_then(|switches| switches.runtime().shown())
                {
                    lay_out(&handle, view, *size);
                }
            }
            WindowEvent::Focused(true) => give_focus(handle.app_handle()),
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

    /// The module went on: the panes page is created now, in `view`, without a restart.
    pub fn open_panes(app: &AppHandle, view: PaneView) -> tauri::Result<()> {
        let window = main_window(app).ok_or(tauri::Error::WindowNotFound)?;
        let size = window.inner_size()?;
        if let Some(canvas) = canvas(app) {
            // From here the view lays the canvas out, not the proportional resize.
            canvas.set_auto_resize(false)?;
        }
        if app.get_webview(PANES).is_none() {
            add_panes(&window, size)?;
        }
        lay_out(&window, view, size);
        move_focus(app);
        Ok(())
    }

    /// The module went off: the panes page goes, and the canvas fills the window again as it
    /// did before N-WP24.
    pub fn close_panes(app: &AppHandle) -> tauri::Result<()> {
        if let Some(panes) = app.get_webview(PANES) {
            panes.close()?;
        }
        let window = main_window(app).ok_or(tauri::Error::WindowNotFound)?;
        let size = window.inner_size()?;
        if let Some(canvas) = canvas(app) {
            canvas.set_bounds(rect(Bounds {
                x: 0,
                y: 0,
                width: size.width,
                height: size.height,
            }))?;
            canvas.show()?;
            canvas.set_auto_resize(true)?;
        }
        move_focus(app);
        Ok(())
    }

    /// The view changed while the module is on.
    pub fn show_view(app: &AppHandle, view: PaneView) -> tauri::Result<()> {
        let window = main_window(app).ok_or(tauri::Error::WindowNotFound)?;
        let size = window.inner_size()?;
        lay_out(&window, view, size);
        move_focus(app);
        Ok(())
    }

    fn add_panes(window: &Window, size: PhysicalSize<u32>) -> tauri::Result<()> {
        let panes = window.add_child(
            WebviewBuilder::new(PANES, WebviewUrl::App(PANES_PAGE.into()))
                .on_navigation(|url| allowed(url, panes_may_navigate_to))
                // A reload — F5 inside the pane, or a crash the webview recovered from —
                // leaves every terminal it opened without a page: their channels belonged to
                // the page that is gone. So the terminals go with it, rather than run on with
                // nobody able to see, type into or close them. A terminal lives exactly as
                // long as the page that opened it; what the next page brings back, when the
                // grid is on screen, is the arrangement, as plain shells (N-WP28,
                // `remember.rs`).
                .on_page_load(|webview, payload| {
                    if payload.event() == PageLoadEvent::Started {
                        crate::panes::close_all(webview.app_handle());
                    }
                }),
            PhysicalPosition::new(0, 0),
            size,
        )?;
        // Created hidden in effect: `lay_out` shows it where the view says, and hides it in
        // the canvas view, before the page has drawn anything.
        watch_focus(&panes, Pane::Panes);
        browser_keys_off(&panes);
        Ok(())
    }

    fn panes_may_navigate_to(url: &Url) -> bool {
        panes_may_navigate(url.scheme(), url.host_str())
    }

    fn rect(bounds: Bounds) -> Rect {
        Rect {
            position: PhysicalPosition::new(bounds.x, bounds.y).into(),
            size: PhysicalSize::new(bounds.width, bounds.height).into(),
        }
    }

    /// Put both webviews where the view says. A webview the view does not show is hidden
    /// first and its bounds are not touched, so the grid hidden behind the canvas keeps its
    /// box and resizes nothing; the shown ones are placed and then shown.
    fn lay_out(window: &Window, view: PaneView, size: PhysicalSize<u32>) {
        let Some(placed) = placement(view, size.width, size.height) else {
            return;
        };
        let app = window.app_handle();
        let both = [(CANVAS, placed.canvas), (PANES, placed.panes)];
        for (label, bounds) in both {
            if bounds.is_none()
                && let Some(webview) = app.get_webview(label)
            {
                let _ = webview.hide();
            }
        }
        for (label, bounds) in both {
            if let (Some(bounds), Some(webview)) = (bounds, app.get_webview(label)) {
                let _ = webview.set_bounds(rect(bounds));
                let _ = webview.show();
            }
        }
    }

    fn focus(app: &AppHandle, pane: Pane) {
        if let Some(webview) = app.get_webview(label(pane)) {
            let _ = webview.set_focus();
        }
    }

    /// The window was reported focused: give the keyboard to the webview that should have
    /// it — **only when neither holds it.** Tauri reports a webview taking the keyboard as the
    /// window being focused too, and answering that report by focusing the webview again
    /// made WebView2 report a loss and a gain, and so another report — 250 to 300 focus and
    /// blur events a second in the grid's page, measured — and every key typed into a
    /// terminal was lost (`nazar_shell::views::Keyboard`).
    fn give_focus(app: &AppHandle) {
        let Some(switches) = app.try_state::<Switches>() else {
            return;
        };
        if let Some(pane) = switches
            .keyboard()
            .on_window_focused(switches.runtime().shown())
        {
            focus(app, pane);
        }
    }

    /// Whether this application has the keyboard: its window is the foreground window. Not
    /// tao's `is_focused`, which is false whenever one of the child webviews holds the
    /// keyboard — that is, whenever the person is in either page.
    fn has_keyboard(app: &AppHandle) -> bool {
        let Some(window) = main_window(app) else {
            return false;
        };
        let Ok(hwnd) = window.hwnd() else {
            return false;
        };
        // SAFETY: no arguments; it returns a handle, or null, and is only compared.
        let foreground = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        !hwnd.0.is_null() && foreground.0 as isize == hwnd.0 as isize
    }

    /// N-WP27, *show this pane*: the keyboard to the grid, so the page can put it in the
    /// pane's terminal — only while the application has it, so a jump never takes the
    /// foreground from another application, and not again when the grid already holds it.
    pub fn focus_panes(app: &AppHandle) {
        if !has_keyboard(app) {
            return;
        }
        if let Some(switches) = app.try_state::<Switches>()
            && let Some(pane) = switches.keyboard().move_to(Pane::Panes)
        {
            focus(app, pane);
        }
    }

    /// After a view change: move the keyboard to the view now shown — but only when the
    /// application already has it. A switch from a hidden window, or from another
    /// application's foreground, must not take the foreground; the next `Focused(true)`
    /// gives it then.
    fn move_focus(app: &AppHandle) {
        if !has_keyboard(app) {
            return;
        }
        if let Some(switches) = app.try_state::<Switches>()
            && let Some(pane) = switches.keyboard().move_to(switches.focus_target())
        {
            focus(app, pane);
        }
    }

    /// Know which webview holds the keyboard: WebView2's own `GotFocus` and `LostFocus`,
    /// which fire for a click, a tab into it, a programmatic focus and another application
    /// taking the keyboard alike.
    fn watch_focus(webview: &Webview, pane: Pane) {
        let app = webview.app_handle().clone();
        let _ = webview.with_webview(move |platform| {
            let got = app.clone();
            let gained = webview2_com::FocusChangedEventHandler::create(Box::new(move |_, _| {
                if let Some(switches) = got.try_state::<Switches>() {
                    switches.focused(pane);
                }
                Ok(())
            }));
            let lost = webview2_com::FocusChangedEventHandler::create(Box::new(move |_, _| {
                if let Some(switches) = app.try_state::<Switches>() {
                    switches.unfocused(pane);
                }
                Ok(())
            }));
            let mut token = 0i64;
            // SAFETY: the controller is the live one wry holds for this webview, the
            // handlers are COM objects that own their closures, and `with_webview` runs
            // this on the thread that owns the controller.
            unsafe {
                let controller = platform.controller();
                let _ = controller.add_GotFocus(&gained, &mut token);
                let _ = controller.add_LostFocus(&lost, &mut token);
            }
        });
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
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORT: u16 = 50_139;

    fn may(url: &str, server: Option<u16>) -> bool {
        let url = Url::parse(url).expect("a URL");
        canvas_may_navigate(&parts(&url), server)
    }

    /// N-WP26s, read through the same URL parser the webview's navigation handler is given:
    /// the canvas's webview goes to the boot page and to its own server's exact origin.
    #[test]
    fn the_canvas_webview_goes_to_its_own_server_and_nowhere_else() {
        for allowed in [
            "http://127.0.0.1:50139/",
            "http://127.0.0.1:50139/index.html?demo=1",
            "HTTP://127.0.0.1:50139/",
            "http://tauri.localhost/",
            "https://tauri.localhost/index.html",
            "tauri://localhost/",
        ] {
            assert!(may(allowed, Some(PORT)), "{allowed}");
        }
        for refused in [
            "http://127.0.0.1:50140/",
            "http://127.0.0.1/",
            "http://127.0.0.1:80/",
            "http://localhost:50139/",
            "http://LOCALHOST:50139/",
            "https://127.0.0.1:50139/",
            "http://[::1]:50139/",
            "http://127.0.0.1:50139@evil.example/",
            "http://evil.example@127.0.0.1:50139/",
            "http://user:pass@127.0.0.1:50139/",
            "http://127.0.0.1.evil.example:50139/",
            "http://127.0.0.2:50139/",
            "http://tauri.localhost/panes.html",
            "http://tauri.localhost:50139/",
            "https://github.com/xfurqan0/nazar",
            "file:///C:/Windows/win.ini",
            "data:text/html,<p>x</p>",
            "javascript:alert(1)",
            "about:blank",
            "ws://127.0.0.1:50139/",
        ] {
            assert!(!may(refused, Some(PORT)), "{refused}");
        }
        // A trailing dot is the same IPv4 address to the parser, or refused: either way no
        // other host gets in.
        let dotted = Url::parse("http://127.0.0.1.:50139/").expect("a URL");
        assert_eq!(
            may(dotted.as_str(), Some(PORT)),
            dotted.host_str() == Some("127.0.0.1"),
            "{dotted}"
        );
        // Before the server is up, and while it is restarted: only the boot page.
        assert!(!may("http://127.0.0.1:50139/", None));
        assert!(may("http://tauri.localhost/", None));
    }

    #[test]
    fn the_address_the_canvas_is_sent_to_is_the_one_it_may_go_to() {
        assert!(may(&canvas_url(PORT), Some(PORT)));
        assert_eq!(canvas_url(PORT), "http://127.0.0.1:50139/");
    }
}

/* ------------------------------------------------------------------ *
 * Linux and macOS: the one webview window they always had
 * ------------------------------------------------------------------ */

#[cfg(not(windows))]
mod platform {
    use nazar_shell::views::PaneView;
    use tauri::{App, AppHandle, Manager, WebviewWindow, WebviewWindowBuilder};

    use super::{CANVAS, allowed, canvas_may_navigate_to, main_config};
    use crate::switches::Runtime;

    /// Build the window `tauri.conf.json` declares, as Tauri used to, under the label the
    /// capabilities name. The module is never on here: the terminals are Windows-only until
    /// N-WP29, and `Runtime::at_start` says so.
    pub fn build(app: &App, _runtime: Runtime) -> tauri::Result<()> {
        let mut config = main_config(app)?;
        config.label = CANVAS.to_owned();
        let handle = app.handle().clone();
        WebviewWindowBuilder::from_config(app, &config)?
            .on_navigation(move |url| allowed(url, |url| canvas_may_navigate_to(&handle, url)))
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

    /// Never called here (`switches::SUPPORTED` is false); present so the module compiles.
    pub fn open_panes(_app: &AppHandle, _view: PaneView) -> tauri::Result<()> {
        Ok(())
    }

    /// Never called here.
    pub fn close_panes(_app: &AppHandle) -> tauri::Result<()> {
        Ok(())
    }

    /// Never called here.
    pub fn show_view(_app: &AppHandle, _view: PaneView) -> tauri::Result<()> {
        Ok(())
    }

    /// Never called here: no pane is ever linked off Windows.
    pub fn focus_panes(_app: &AppHandle) {}
}
