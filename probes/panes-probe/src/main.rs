//! N-WP22's probe: three questions about the panes module (`docs/PANES.md`), answered by
//! running them rather than by reading about them.
//!
//! ```text
//!   panes-probe a      Q1, arrangement A: one window, two child webviews (canvas + panes)
//!   panes-probe b      Q1, arrangement B: one local page that frames the canvas
//!   panes-probe pty    Q2: portable-pty → Channel → xterm.js; cwd, resize, echo, 10 MB flood
//!   panes-probe job    Q2: the job object; waits to be killed by `scripts/run-job-test.ps1`
//!   panes-probe webgl  Q3: xterm.js WebGL renderers until WebView2 drops one
//!
//!   options: --out <dir>  (default ./results)   --port <n>  (canvas stand-in, default 47613)
//!            --cwd <dir>  (the terminal's folder; default: the system temp folder)
//! ```
//!
//! Every mode drives itself, writes `<out>/<mode>.json`, prints it and exits — except `job`,
//! which writes `<out>/job-pids.json`, prints `READY` and waits for its driver to kill it by
//! pid. A watchdog ends every mode that has not finished on time. Nothing here is product
//! code; `README.md` beside this crate says how to run it and what each number means.

#[cfg(not(windows))]
compile_error!("panes-probe measures WebView2, ConPTY and job objects: it is Windows-only");

mod canvas_server;
mod procs;
mod pty;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::webview::{WebviewBuilder, WebviewWindowBuilder};
use tauri::window::WindowBuilder;
use tauri::{
    AppHandle, LogicalSize, PhysicalPosition, PhysicalSize, Rect, RunEvent, State, Url, Webview,
    WebviewUrl, WindowEvent,
};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    A,
    B,
    Pty,
    Job,
    Webgl,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::A => "a",
            Mode::B => "b",
            Mode::Pty => "pty",
            Mode::Job => "job",
            Mode::Webgl => "webgl",
        }
    }
    fn deadline(self) -> Duration {
        Duration::from_secs(match self {
            Mode::A | Mode::B => 150,
            Mode::Pty => 240,
            Mode::Job => 180,
            Mode::Webgl => 150,
        })
    }
}

struct Args {
    mode: Mode,
    out: PathBuf,
    port: u16,
    cwd: PathBuf,
    focus_wait: Duration,
}

fn parse_args() -> Result<Args, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mode = match raw.first().map(String::as_str) {
        Some("a") => Mode::A,
        Some("b") => Mode::B,
        Some("pty") => Mode::Pty,
        Some("job") => Mode::Job,
        Some("webgl") => Mode::Webgl,
        _ => {
            return Err("usage: panes-probe <a|b|pty|job|webgl> [--out dir] [--port n] [--cwd dir] [--focus-wait secs]".into());
        }
    };
    let value = |flag: &str| {
        raw.iter()
            .position(|a| a == flag)
            .and_then(|i| raw.get(i + 1))
            .cloned()
    };
    Ok(Args {
        mode,
        out: value("--out").map_or_else(|| PathBuf::from("results"), PathBuf::from),
        port: value("--port")
            .and_then(|p| p.parse().ok())
            .unwrap_or(47613),
        cwd: value("--cwd").map_or_else(std::env::temp_dir, PathBuf::from),
        focus_wait: Duration::from_secs(
            value("--focus-wait")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        ),
    })
}

/* ------------------------------------------------------------------ *
 * What the pages send back
 * ------------------------------------------------------------------ */

struct Inbound {
    kind: String,
    data: Value,
    from: String,
    at: Instant,
}

impl Inbound {
    fn place(&self) -> &str {
        self.data.get("where").and_then(Value::as_str).unwrap_or("")
    }
}

struct Probe {
    args: Args,
    started: Instant,
    results: Mutex<Map<String, Value>>,
    inbox: Mutex<Vec<Inbound>>,
    arrived: Condvar,
    /// The last `state` each page pushed, keyed by the page's own `where`.
    states: Mutex<HashMap<String, Value>>,
    ptys: pty::Ptys,
    guard_navigation: AtomicBool,
    navigations: Mutex<Vec<Value>>,
    canvas_port: Mutex<u16>,
    finished: AtomicBool,
}

impl Probe {
    fn put(&self, key: &str, value: Value) {
        if let Ok(mut results) = self.results.lock() {
            results.insert(key.to_owned(), value);
        }
    }

    fn push(&self, kind: String, data: Value, from: String) {
        if kind == "state" {
            if let Some(place) = data.get("where").and_then(Value::as_str) {
                if let Ok(mut states) = self.states.lock() {
                    states.insert(place.to_owned(), data.clone());
                }
            }
        }
        if let Ok(mut inbox) = self.inbox.lock() {
            inbox.push(Inbound {
                kind,
                data,
                from,
                at: Instant::now(),
            });
        }
        self.arrived.notify_all();
    }

    /// The earliest message that matches, removed from the inbox; `None` on timeout.
    fn wait(&self, timeout: Duration, matches: impl Fn(&Inbound) -> bool) -> Option<Inbound> {
        let deadline = Instant::now() + timeout;
        let mut inbox = self.inbox.lock().ok()?;
        loop {
            if let Some(index) = inbox.iter().position(&matches) {
                return Some(inbox.remove(index));
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            inbox = self.arrived.wait_timeout(inbox, deadline - now).ok()?.0;
        }
    }

    fn state(&self, place: &str) -> Value {
        self.states
            .lock()
            .ok()
            .and_then(|s| s.get(place).cloned())
            .unwrap_or(Value::Null)
    }

    fn ms_since(&self, at: Instant) -> f64 {
        (at.elapsed().as_micros() as f64) / 1000.0
    }
}

/* ------------------------------------------------------------------ *
 * Commands
 * ------------------------------------------------------------------ */

fn caller(webview: &Webview) -> Value {
    json!({
        "granted": true,
        "webview": webview.label(),
        "window": webview.window().label(),
        "webviewUrl": webview.url().map(|u| u.to_string()).unwrap_or_default(),
    })
}

#[tauri::command]
async fn report(
    webview: Webview,
    probe: State<'_, Arc<Probe>>,
    kind: String,
    data: Value,
) -> Result<(), String> {
    probe.push(kind, data, webview.label().to_owned());
    Ok(())
}

#[tauri::command]
async fn probe_info(probe: State<'_, Arc<Probe>>) -> Result<Value, String> {
    Ok(json!({
        "mode": probe.args.mode.name(),
        "port": *probe.canvas_port.lock().map_err(|e| e.to_string())?,
        "cwd": probe.args.cwd.display().to_string(),
    }))
}

/// Stands in for every command that spawns a process. It spawns nothing: what is measured
/// is who may call it.
#[tauri::command]
async fn privileged(webview: Webview) -> Result<Value, String> {
    Ok(caller(&webview))
}

/// The same, granted by a window-scoped capability (the anti-pattern).
#[tauri::command]
async fn privileged_window_scoped(webview: Webview) -> Result<Value, String> {
    Ok(caller(&webview))
}

/// Stands in for the canvas's own commands (`shell_info`, `jump_to_session`, ...).
#[tauri::command]
async fn canvas_ping(webview: Webview) -> Result<Value, String> {
    Ok(caller(&webview))
}

#[tauri::command]
async fn pty_open(
    probe: State<'_, Arc<Probe>>,
    cwd: String,
    cols: u16,
    rows: u16,
    shell: Option<String>,
    on_data: Channel<InvokeResponseBody>,
) -> Result<Value, String> {
    probe.ptys.open(shell, &cwd, cols, rows, on_data)
}

#[tauri::command]
async fn pty_write(probe: State<'_, Arc<Probe>>, id: u32, data: String) -> Result<(), String> {
    probe.ptys.write(id, &data)
}

#[tauri::command]
async fn pty_resize(
    probe: State<'_, Arc<Probe>>,
    id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    probe.ptys.resize(id, cols, rows)
}

#[tauri::command]
async fn pty_close(probe: State<'_, Arc<Probe>>, id: u32) -> Result<(), String> {
    probe.ptys.close(id)
}

#[tauri::command]
async fn pty_stats(
    probe: State<'_, Arc<Probe>>,
    id: u32,
    reset_echo: Option<bool>,
) -> Result<Value, String> {
    probe.ptys.stats(id, reset_echo.unwrap_or(false))
}

/* ------------------------------------------------------------------ *
 * Start and finish
 * ------------------------------------------------------------------ */

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(usage) => {
            eprintln!("{usage}");
            std::process::exit(64);
        }
    };
    let _ = std::fs::create_dir_all(&args.out);
    let probe = Arc::new(Probe {
        args,
        started: Instant::now(),
        results: Mutex::new(Map::new()),
        inbox: Mutex::new(Vec::new()),
        arrived: Condvar::new(),
        states: Mutex::new(HashMap::new()),
        ptys: pty::Ptys::default(),
        guard_navigation: AtomicBool::new(false),
        navigations: Mutex::new(Vec::new()),
        canvas_port: Mutex::new(0),
        finished: AtomicBool::new(false),
    });
    probe.put("mode", json!(probe.args.mode.name()));
    probe.put("pid", json!(std::process::id()));

    let for_setup = Arc::clone(&probe);
    let application = tauri::Builder::default()
        .manage(Arc::clone(&probe))
        .invoke_handler(tauri::generate_handler![
            report,
            probe_info,
            privileged,
            privileged_window_scoped,
            canvas_ping,
            pty_open,
            pty_write,
            pty_resize,
            pty_close,
            pty_stats
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let probe = Arc::clone(&for_setup);
            std::thread::spawn(move || {
                let outcome = match probe.args.mode {
                    Mode::A => run_a(&handle, &probe),
                    Mode::B => run_b(&handle, &probe),
                    Mode::Pty => run_pty(&handle, &probe),
                    Mode::Job => run_job(&handle, &probe),
                    Mode::Webgl => run_webgl(&handle, &probe),
                };
                if let Err(error) = outcome {
                    probe.put("error", json!(error));
                }
                finish(&handle, &probe, 0);
            });

            let handle = app.handle().clone();
            let probe = Arc::clone(&for_setup);
            std::thread::spawn(move || {
                std::thread::sleep(probe.args.mode.deadline());
                probe.put("timedOut", json!(true));
                finish(&handle, &probe, 2);
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the probe could not start");

    application.run(|_, event| {
        // Windows come and go during a probe; only `finish` ends it.
        if let RunEvent::ExitRequested { api, code, .. } = event {
            if code.is_none() {
                api.prevent_exit();
            }
        }
    });
}

fn finish(app: &AppHandle, probe: &Probe, code: i32) {
    if probe.finished.swap(true, Ordering::SeqCst) {
        return;
    }
    probe.put("elapsedMs", json!(probe.ms_since(probe.started)));
    if let Ok(navigations) = probe.navigations.lock() {
        if !navigations.is_empty() {
            probe.put("navigations", json!(*navigations));
        }
    }
    let results = probe
        .results
        .lock()
        .map(|r| Value::Object(r.clone()))
        .unwrap_or(Value::Null);
    let text = serde_json::to_string_pretty(&results).unwrap_or_default();
    let path = probe
        .args
        .out
        .join(format!("{}.json", probe.args.mode.name()));
    let _ = std::fs::write(&path, &text);
    println!("{text}");
    println!("written: {}", path.display());
    app.exit(code);
    // `exit` asks the event loop; if it is wedged, the process still ends.
    std::thread::sleep(Duration::from_secs(5));
    std::process::exit(code);
}

/* ------------------------------------------------------------------ *
 * Q1 · A — one window, two child webviews
 * ------------------------------------------------------------------ */

#[derive(Clone, Copy, PartialEq, Debug)]
enum Layout {
    Split,
    GridOnly,
}

fn apply_layout(canvas: &Webview, panes: &Webview, layout: Layout, size: PhysicalSize<u32>) {
    let half = size.width / 2;
    match layout {
        Layout::Split => {
            let _ = canvas.set_bounds(Rect {
                position: PhysicalPosition::new(0, 0).into(),
                size: PhysicalSize::new(half, size.height).into(),
            });
            let _ = canvas.show();
            let _ = panes.set_bounds(Rect {
                position: PhysicalPosition::new(half as i32, 0).into(),
                size: PhysicalSize::new(size.width - half, size.height).into(),
            });
        }
        Layout::GridOnly => {
            let _ = canvas.hide();
            let _ = panes.set_bounds(Rect {
                position: PhysicalPosition::new(0, 0).into(),
                size: size.into(),
            });
        }
    }
}

fn run_a(app: &AppHandle, probe: &Arc<Probe>) -> Result<(), String> {
    let port = canvas_server::start(probe.args.port)?;
    *probe.canvas_port.lock().map_err(|e| e.to_string())? = port;
    let canvas_url: Url = format!("http://127.0.0.1:{port}/canvas.html?mode=a")
        .parse()
        .map_err(|e| format!("{e}"))?;

    let created = Instant::now();
    let window = WindowBuilder::new(app, "probe-a")
        .title("panes-probe - A: two webviews in one window")
        .inner_size(1200.0, 760.0)
        .position(60.0, 60.0)
        .focused(false)
        .build()
        .map_err(|e| format!("window: {e}"))?;
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    probe.put("scaleFactor", json!(scale));

    let guard = Arc::clone(probe);
    let canvas = window
        .add_child(
            WebviewBuilder::new("canvas", WebviewUrl::External(canvas_url.clone())).on_navigation(
                move |url| {
                    let own = url.host_str() == Some("127.0.0.1") && url.port() == Some(port);
                    let allowed = own || !guard.guard_navigation.load(Ordering::SeqCst);
                    if let Ok(mut log) = guard.navigations.lock() {
                        log.push(
                            json!({ "webview": "canvas", "url": url.as_str(), "allowed": allowed }),
                        );
                    }
                    allowed
                },
            ),
            PhysicalPosition::new(0, 0),
            PhysicalSize::new(size.width / 2, size.height),
        )
        .map_err(|e| format!("canvas webview: {e}"))?;
    let panes = window
        .add_child(
            WebviewBuilder::new("panes", WebviewUrl::App("panes-a.html".into())),
            PhysicalPosition::new((size.width / 2) as i32, 0),
            PhysicalSize::new(size.width - size.width / 2, size.height),
        )
        .map_err(|e| format!("panes webview: {e}"))?;

    // Child webviews do not follow the window by themselves; the layout is re-applied on
    // every resize, which is what the product would do.
    let layout = Arc::new(Mutex::new(Layout::Split));
    {
        let (canvas, panes, layout) = (canvas.clone(), panes.clone(), Arc::clone(&layout));
        window.on_window_event(move |event| {
            if let WindowEvent::Resized(size) = event {
                if let Ok(current) = layout.lock() {
                    apply_layout(&canvas, &panes, *current, *size);
                }
            }
        });
    }

    // 1. Both pages up, and what each one may call.
    let ready_c = probe.wait(Duration::from_secs(20), |m| {
        m.kind == "page-ready" && m.from == "canvas"
    });
    let ready_p = probe.wait(Duration::from_secs(20), |m| {
        m.kind == "page-ready" && m.from == "panes"
    });
    probe.put(
        "readyMs",
        json!({
            "canvas": ready_c.as_ref().map(|m| (m.at - created).as_millis() as u64),
            "panes": ready_p.as_ref().map(|m| (m.at - created).as_millis() as u64),
        }),
    );
    for (place, key) in [("canvas", "canvasSecurity"), ("panes", "panesSecurity")] {
        let found = probe.wait(Duration::from_secs(15), |m| {
            m.kind == "security" && m.from == place
        });
        probe.put(
            key,
            found.map_or(
                Value::Null,
                |m| json!({ "receivedFrom": m.from, "data": m.data }),
            ),
        );
    }

    // 2. Layout: grid alone, back to split, then a window resize.
    let mut layouts = Vec::new();
    for (name, target) in [("grid-only", Layout::GridOnly), ("split", Layout::Split)] {
        let t = Instant::now();
        *layout.lock().map_err(|e| e.to_string())? = target;
        let size = window.inner_size().map_err(|e| e.to_string())?;
        apply_layout(&canvas, &panes, target, size);
        let panes_w = if target == Layout::GridOnly {
            size.width
        } else {
            size.width - size.width / 2
        };
        let expected = (f64::from(panes_w) / scale).round() as i64;
        let seen = probe.wait(Duration::from_secs(3), |m| {
            m.kind == "state"
                && m.place() == "panes"
                && m.at >= t
                && (m.data["w"].as_i64().unwrap_or(0) - expected).abs() <= 2
        });
        std::thread::sleep(Duration::from_millis(400));
        layouts.push(json!({
            "layout": name,
            "panesExpectedCssWidth": expected,
            "panesResizedAfterMs": seen.as_ref().map(|m| (m.at - t).as_micros() as f64 / 1000.0),
            "panes": probe.state("panes"),
            "canvas": probe.state("canvas"),
        }));
    }
    {
        let t = Instant::now();
        window
            .set_size(LogicalSize::new(1000.0, 640.0))
            .map_err(|e| e.to_string())?;
        let size = PhysicalSize::new(
            (1000.0 * scale).round() as u32,
            (640.0 * scale).round() as u32,
        );
        let expected_p = (f64::from(size.width - size.width / 2) / scale).round() as i64;
        let expected_c = (f64::from(size.width / 2) / scale).round() as i64;
        let seen_p = probe.wait(Duration::from_secs(3), |m| {
            m.kind == "state"
                && m.place() == "panes"
                && m.at >= t
                && (m.data["w"].as_i64().unwrap_or(0) - expected_p).abs() <= 2
        });
        let seen_c = probe.wait(Duration::from_secs(3), |m| {
            m.kind == "state"
                && m.place() == "canvas"
                && m.at >= t
                && (m.data["w"].as_i64().unwrap_or(0) - expected_c).abs() <= 2
        });
        std::thread::sleep(Duration::from_millis(300));
        layouts.push(json!({
            "layout": "window resized to 1000x640 (split)",
            "panesResizedAfterMs": seen_p.as_ref().map(|m| (m.at - t).as_micros() as f64 / 1000.0),
            "canvasResizedAfterMs": seen_c.as_ref().map(|m| (m.at - t).as_micros() as f64 / 1000.0),
            "canvasBounds": format!("{:?}", canvas.bounds().ok()),
            "panesBounds": format!("{:?}", panes.bounds().ok()),
            "panes": probe.state("panes"),
            "canvas": probe.state("canvas"),
        }));
    }
    probe.put("layouts", json!(layouts));

    // 3. Keyboard focus between the two webviews.
    let hwnd = procs::hwnd_from(window.hwnd().map_err(|e| e.to_string())?.0 as isize);
    let point = |place: &str| -> Option<(i32, i32)> {
        let state = probe.state(place);
        let webview = if place == "canvas" { &canvas } else { &panes };
        let origin = window.inner_position().ok()?;
        let offset = webview.position().ok()?;
        target(&state, origin.x + offset.x, origin.y + offset.y)
    };
    let mut steps = vec![
        Step::Click("panes", "aa"),
        Step::Click("canvas", "bb"),
        Step::Click("panes", "cc"),
    ];
    steps.push(Step::Programmatic("canvas", "dd"));
    steps.push(Step::Programmatic("panes", "ee"));
    let focus = focus_test(probe, hwnd, &point, &steps, |place| {
        let _ = if place == "canvas" {
            canvas.set_focus()
        } else {
            panes.set_focus()
        };
    });
    probe.put("focus", focus);

    // 4. The canvas webview showing the app's own origin: framed, then navigated, then
    //    navigated with a guard on.
    let _ = canvas.eval("window.probeCommand && window.probeCommand({ cmd: 'frame-local' })");
    let framed = probe.wait(Duration::from_secs(8), |m| m.kind == "framed-result");
    probe.put(
        "canvasFramesAppPage",
        framed.map_or(
            json!("no report within 8 s"),
            |m| json!({ "receivedFrom": m.from, "data": m.data }),
        ),
    );

    let _ = canvas.eval("window.probeCommand && window.probeCommand({ cmd: 'hijack' })");
    let hijacked = probe.wait(Duration::from_secs(8), |m| m.kind == "hijack-result");
    probe.put(
        "canvasNavigatesToAppPage",
        hijacked.map_or(
            json!("no report within 8 s"),
            |m| json!({ "receivedFrom": m.from, "data": m.data }),
        ),
    );

    let _ = canvas.navigate(canvas_url.clone());
    let back = probe.wait(Duration::from_secs(10), |m| {
        m.kind == "security" && m.from == "canvas"
    });
    probe.guard_navigation.store(true, Ordering::SeqCst);
    let _ = canvas.eval("window.probeCommand && window.probeCommand({ cmd: 'hijack' })");
    let guarded = probe.wait(Duration::from_secs(5), |m| m.kind == "hijack-result");
    probe.put(
        "canvasNavigatesWithGuard",
        json!({
            "canvasBackOnItsOrigin": back.is_some(),
            "hijackPageReported": guarded.map(|m| m.data),
            "canvasUrlAfter": canvas.url().map(|u| u.to_string()).unwrap_or_default(),
        }),
    );

    // 5. The postMessage path, last, because it switches the canvas page's IPC for good.
    let _ = canvas.eval("window.probeCommand && window.probeCommand({ cmd: 'pm-test' })");
    let pm = probe.wait(Duration::from_secs(10), |m| m.kind == "security-pm");
    probe.put(
        "canvasPostMessagePath",
        pm.map_or(json!("no report within 10 s"), |m| m.data),
    );
    Ok(())
}

/* ------------------------------------------------------------------ *
 * Q1 · B — one local page framing the canvas
 * ------------------------------------------------------------------ */

fn run_b(app: &AppHandle, probe: &Arc<Probe>) -> Result<(), String> {
    let port = canvas_server::start(probe.args.port)?;
    *probe.canvas_port.lock().map_err(|e| e.to_string())? = port;

    let created = Instant::now();
    let window = WebviewWindowBuilder::new(app, "host", WebviewUrl::App("host-b.html".into()))
        .title("panes-probe - B: one page framing the canvas")
        .inner_size(1200.0, 760.0)
        .position(60.0, 60.0)
        .focused(false)
        .build()
        .map_err(|e| format!("window: {e}"))?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    probe.put("scaleFactor", json!(scale));

    let ready_h = probe.wait(Duration::from_secs(20), |m| {
        m.kind == "page-ready" && m.place() == "host"
    });
    let ready_c = probe.wait(Duration::from_secs(20), |m| {
        m.kind == "page-ready" && m.place() == "canvas"
    });
    probe.put(
        "readyMs",
        json!({
            "host": ready_h.as_ref().map(|m| (m.at - created).as_millis() as u64),
            "canvasFrame": ready_c.as_ref().map(|m| (m.at - created).as_millis() as u64),
            "canvasFrameReadyArrivedVia": ready_c.as_ref().map(|m| m.data.get("via").cloned().unwrap_or(json!("ipc"))),
        }),
    );
    let host_sec = probe.wait(Duration::from_secs(15), |m| {
        m.kind == "security" && m.place() == "host"
    });
    probe.put("hostSecurity", host_sec.map_or(Value::Null, |m| m.data));
    // The frame's own report over IPC, and the same report relayed by the host over
    // postMessage: whichever arrives says what the frame could do.
    let direct = probe.wait(Duration::from_secs(10), |m| {
        m.kind == "security" && m.place() == "canvas" && m.data.get("via").is_none()
    });
    let relayed = probe.wait(Duration::from_secs(5), |m| {
        m.kind == "security" && m.place() == "canvas" && m.data.get("via").is_some()
    });
    probe.put(
        "canvasFrameSecurity",
        json!({
            "overIpc": direct.map(|m| json!({ "receivedFrom": m.from, "data": m.data })),
            "relayedByHost": relayed.map(|m| m.data),
        }),
    );
    let none = probe.wait(Duration::from_secs(10), |m| m.kind == "frame-none");
    probe.put("frameAncestorsNone", none.map_or(Value::Null, |m| m.data));

    // Layout: CSS only, inside one page.
    let mut layouts = Vec::new();
    for name in ["grid-only", "split"] {
        let t = Instant::now();
        let _ = window.eval(format!(
            "window.probeCommand && window.probeCommand({{ cmd: 'layout', layout: '{name}' }})"
        ));
        let seen = probe.wait(Duration::from_secs(3), |m| {
            m.kind == "state"
                && m.place() == "host"
                && m.at >= t
                && m.data["layout"].as_str() == Some(name)
        });
        std::thread::sleep(Duration::from_millis(400));
        layouts.push(json!({
            "layout": name,
            "hostReportedAfterMs": seen.as_ref().map(|m| (m.at - t).as_micros() as f64 / 1000.0),
            "host": probe.state("host"),
            "canvas": probe.state("canvas"),
        }));
    }
    {
        let t = Instant::now();
        window
            .set_size(LogicalSize::new(1000.0, 640.0))
            .map_err(|e| e.to_string())?;
        let seen_h = probe.wait(Duration::from_secs(3), |m| {
            m.kind == "state"
                && m.place() == "host"
                && m.at >= t
                && m.data["w"].as_i64() == Some(1000)
        });
        let seen_c = probe.wait(Duration::from_secs(3), |m| {
            m.kind == "state" && m.place() == "canvas" && m.at >= t
        });
        std::thread::sleep(Duration::from_millis(300));
        layouts.push(json!({
            "layout": "window resized to 1000x640 (split)",
            "hostResizedAfterMs": seen_h.as_ref().map(|m| (m.at - t).as_micros() as f64 / 1000.0),
            "canvasResizedAfterMs": seen_c.as_ref().map(|m| (m.at - t).as_micros() as f64 / 1000.0),
            "host": probe.state("host"),
            "canvas": probe.state("canvas"),
        }));
    }
    probe.put("layouts", json!(layouts));

    // Focus: the host page and the frame.
    let hwnd = procs::hwnd_from(window.hwnd().map_err(|e| e.to_string())?.0 as isize);
    let point = |place: &str| -> Option<(i32, i32)> {
        let origin = window.inner_position().ok()?;
        let state = probe.state(place);
        if place == "canvas" {
            // The frame's rectangle inside the host page, then the input inside the frame.
            let host = probe.state("host");
            let dpr = host["dpr"].as_f64().unwrap_or(1.0);
            let fx = (host["frame"]["x"].as_f64()? * dpr).round() as i32;
            let fy = (host["frame"]["y"].as_f64()? * dpr).round() as i32;
            target(&state, origin.x + fx, origin.y + fy)
        } else {
            target(&state, origin.x, origin.y)
        }
    };
    let steps = vec![
        Step::Click("host", "aa"),
        Step::Click("canvas", "bb"),
        Step::Click("host", "cc"),
    ];
    let focus = focus_test(probe, hwnd, &point, &steps, |_| {});
    probe.put("focus", focus);

    // The postMessage path from inside the frame, last.
    let _ = window.eval("window.probeCommand && window.probeCommand({ cmd: 'pm-test' })");
    let pm_direct = probe.wait(Duration::from_secs(20), |m| {
        m.kind == "security-pm" && m.data.get("via").is_none()
    });
    let pm_relayed = probe.wait(Duration::from_secs(6), |m| {
        m.kind == "security-pm" && m.data.get("via").is_some()
    });
    probe.put(
        "canvasFramePostMessagePath",
        json!({
            "overIpc": pm_direct.map(|m| m.data),
            "relayedByHost": pm_relayed.map(|m| m.data),
        }),
    );
    Ok(())
}

/* ------------------------------------------------------------------ *
 * The focus test, shared by A and B
 * ------------------------------------------------------------------ */

enum Step {
    /// Click the page's input, then type.
    Click(&'static str, &'static str),
    /// Move focus with `Webview::set_focus` (WebView2's MoveFocus), then type.
    Programmatic(&'static str, &'static str),
}

/// The centre of a page's input in screen pixels, from the page's own report.
fn target(state: &Value, origin_x: i32, origin_y: i32) -> Option<(i32, i32)> {
    let dpr = state["dpr"].as_f64().unwrap_or(1.0);
    let r = &state["rect"];
    let x = r["x"].as_f64()? + r["w"].as_f64()? / 2.0;
    let y = r["y"].as_f64()? + r["h"].as_f64()? / 2.0;
    Some((
        origin_x + (x * dpr).round() as i32,
        origin_y + (y * dpr).round() as i32,
    ))
}

fn focus_test(
    probe: &Probe,
    hwnd: windows::Win32::Foundation::HWND,
    point: &dyn Fn(&str) -> Option<(i32, i32)>,
    steps: &[Step],
    focus_webview: impl Fn(&str),
) -> Value {
    std::thread::sleep(Duration::from_millis(500));
    let in_front_at_start = procs::is_foreground(hwnd);
    // The probe never asks to be put in front: the person at the machine may be using
    // another application, and input sent then would land in it. With `--focus-wait N` it
    // waits up to N seconds for that person to click the probe's window themselves.
    let waited = Instant::now();
    let mut in_front = in_front_at_start;
    while !in_front && waited.elapsed() < probe.args.focus_wait {
        std::thread::sleep(Duration::from_millis(200));
        in_front = procs::is_foreground(hwnd);
    }
    if !in_front {
        return json!({
            "skipped": "the probe window was not in front, so no input was sent anywhere; run with --focus-wait 30 and click the window to measure focus",
            "waitedMs": waited.elapsed().as_millis() as u64,
        });
    }
    // The person's click is what brought the window forward; give them time to let go.
    std::thread::sleep(Duration::from_millis(800));

    let mut log = Vec::new();
    for step in steps {
        let (place, text, how) = match step {
            Step::Click(place, text) => (*place, *text, "click"),
            Step::Programmatic(place, text) => (*place, *text, "set_focus"),
        };
        let outcome = (|| -> Result<(), String> {
            match step {
                Step::Click(..) => {
                    let (x, y) =
                        point(place).ok_or_else(|| format!("no rectangle reported for {place}"))?;
                    procs::click(hwnd, x, y)?;
                }
                Step::Programmatic(..) => {
                    focus_webview(place);
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            procs::type_text(hwnd, text)
        })();
        std::thread::sleep(Duration::from_millis(350));
        let snapshot: Map<String, Value> = probe
            .states
            .lock()
            .map(|s| {
                s.iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            json!({ "value": v["value"], "hasFocus": v["focused"], "active": v["active"] }),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let stop = outcome.is_err();
        log.push(json!({
            "step": format!("{how} {place}, type {text:?}"),
            "error": outcome.err(),
            "after": snapshot,
        }));
        if stop {
            break;
        }
    }
    json!({ "inFrontAtStart": in_front_at_start, "steps": log })
}

/* ------------------------------------------------------------------ *
 * Q2 — the terminal, and the job object
 * ------------------------------------------------------------------ */

fn run_pty(app: &AppHandle, probe: &Arc<Probe>) -> Result<(), String> {
    let _window = WebviewWindowBuilder::new(app, "panes", WebviewUrl::App("pty.html".into()))
        .title("panes-probe - Q2: a shell over a Channel")
        .inner_size(1180.0, 760.0)
        .position(60.0, 60.0)
        .focused(false)
        .build()
        .map_err(|e| format!("window: {e}"))?;
    let result = probe.wait(Duration::from_secs(220), |m| m.kind == "pty-result");
    probe.put(
        "spawns",
        json!(*probe.ptys.spawn_log.lock().map_err(|e| e.to_string())?),
    );
    match result {
        Some(result) => {
            probe.put("page", result.data);
            Ok(())
        }
        None => {
            // Say how far the page got: its last progress report, partial results and all.
            let progress: Vec<Value> = probe
                .inbox
                .lock()
                .map(|inbox| {
                    inbox
                        .iter()
                        .filter(|m| m.kind == "pty-progress")
                        .map(|m| m.data.clone())
                        .collect()
                })
                .unwrap_or_default();
            probe.put(
                "progressSteps",
                json!(
                    progress
                        .iter()
                        .map(|p| p["step"].clone())
                        .collect::<Vec<_>>()
                ),
            );
            probe.put(
                "errors",
                json!(
                    progress
                        .iter()
                        .filter_map(|p| p.get("error").cloned())
                        .collect::<Vec<_>>()
                ),
            );
            probe.put(
                "lastProgress",
                progress
                    .iter()
                    .rev()
                    .find(|p| p.get("partial").is_some())
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            Err("the page sent no result".into())
        }
    }
}

fn run_job(app: &AppHandle, probe: &Arc<Probe>) -> Result<(), String> {
    let _window = WebviewWindowBuilder::new(app, "panes", WebviewUrl::App("pty.html".into()))
        .title("panes-probe - Q2: the job object")
        .inner_size(1000.0, 640.0)
        .position(60.0, 60.0)
        .focused(false)
        .build()
        .map_err(|e| format!("window: {e}"))?;
    let spawned = probe
        .wait(Duration::from_secs(90), |m| m.kind == "job-spawned")
        .ok_or("the page never reported its grandchildren as started")?;
    std::thread::sleep(Duration::from_millis(1500));

    let me = std::process::id();
    let all = procs::snapshot();
    let below = procs::descendants(me, &all);
    let mut processes = Vec::new();
    {
        let job = probe.ptys.job.lock().map_err(|e| e.to_string())?;
        let job = job.as_ref().ok_or("no job object was created")?;
        probe.put("jobHandleInheritable", json!(job.inheritable()));
        for entry in &all {
            let in_job = job.contains(entry.pid);
            let descendant = below.iter().any(|b| b.pid == entry.pid);
            if in_job == Some(true) || descendant {
                processes.push(json!({
                    "pid": entry.pid,
                    "ppid": entry.ppid,
                    "exe": entry.exe,
                    "inJob": in_job,
                    "descendantOfProbe": descendant,
                    "created": procs::creation_time(entry.pid),
                }));
            }
        }
    }
    let record = json!({
        "probePid": me,
        "probeCreated": procs::creation_time(me),
        "jobHandleInheritable": probe.results.lock().ok().and_then(|r| r.get("jobHandleInheritable").cloned()),
        "spawns": *probe.ptys.spawn_log.lock().map_err(|e| e.to_string())?,
        "page": spawned.data,
        "processes": processes,
    });
    let path = probe.args.out.join("job-pids.json");
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&record).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    println!("READY {}", path.display());
    // Wait to be killed. If the driver never does, the watchdog ends the probe cleanly,
    // and the job takes the terminals with it on the way out.
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/* ------------------------------------------------------------------ *
 * Q3 — WebGL renderers
 * ------------------------------------------------------------------ */

fn run_webgl(app: &AppHandle, probe: &Arc<Probe>) -> Result<(), String> {
    let _window = WebviewWindowBuilder::new(app, "panes", WebviewUrl::App("webgl.html".into()))
        .title("panes-probe - Q3: WebGL renderers")
        .inner_size(1600.0, 960.0)
        .position(40.0, 40.0)
        .focused(false)
        .build()
        .map_err(|e| format!("window: {e}"))?;
    let result = probe
        .wait(Duration::from_secs(140), |m| m.kind == "webgl-result")
        .ok_or("the page sent no result")?;
    probe.put("page", result.data);
    Ok(())
}
