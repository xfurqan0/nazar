//! A stand-in for the canvas server: three files on the loopback address, with the real
//! server's security headers.
//!
//! The policy is `contentSecurityPolicy(true)` from `packages/server/src/http.ts` — the one the
//! desktop shell's `--shell-ipc` asks for — with two changes the probes need, both named by
//! the query string so that each request says which variant it got:
//!
//! * `fa=none` keeps the real `frame-ancestors 'none'`. `fa=app` replaces it with the app's
//!   own origin, which is what the server would have to send for probe B's frame to load.
//! * `style-src` admits inline styles and `frame-src` admits the app's origin, so that the
//!   stand-in can play the part of a hostile page on 127.0.0.1 that frames the app's own
//!   pages. The real canvas, with `default-src 'none'`, frames nothing.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

const HTML: &str = include_str!("../canvas/canvas.html");
const SCRIPT: &str = include_str!("../canvas/canvas.js");
const STYLE: &str = include_str!("../canvas/canvas.css");

/// The origin Tauri serves the app's own pages from on Windows (`useHttpsScheme: false`).
pub const APP_ORIGIN: &str = "http://tauri.localhost";

pub fn start(port: u16) -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|error| format!("the canvas stand-in could not bind 127.0.0.1:{port}: {error}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream));
        }
    });
    Ok(port)
}

fn policy(frame_ancestors: &str) -> String {
    [
        "default-src 'none'",
        "script-src 'self'",
        "style-src 'self' 'unsafe-inline'",
        "img-src 'self' data:",
        "font-src 'self'",
        "connect-src 'self' ipc: http://ipc.localhost",
        &format!("frame-src {APP_ORIGIN}"),
        "base-uri 'none'",
        "form-action 'none'",
        &format!("frame-ancestors {frame_ancestors}"),
    ]
    .join("; ")
}

fn serve(mut stream: TcpStream) {
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") && request.len() < 16 * 1024 {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => request.extend_from_slice(&chunk[..n]),
        }
    }
    let text = String::from_utf8_lossy(&request);
    let target = text.split_whitespace().nth(1).unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let frame_ancestors = if query.split('&').any(|pair| pair == "fa=app") {
        APP_ORIGIN.to_owned()
    } else {
        "'none'".to_owned()
    };

    let (status, kind, body) = match path {
        "/" | "/canvas.html" => ("200 OK", "text/html; charset=utf-8", HTML),
        "/canvas.js" => ("200 OK", "text/javascript; charset=utf-8", SCRIPT),
        "/canvas.css" => ("200 OK", "text/css; charset=utf-8", STYLE),
        _ => ("404 Not Found", "text/plain; charset=utf-8", "not found"),
    };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    if kind.starts_with("text/html") {
        head.push_str(&format!(
            "Content-Security-Policy: {}\r\n",
            policy(&frame_ancestors)
        ));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}
