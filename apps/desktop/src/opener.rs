//! The two links the canvas shows, opened in the machine's browser.
//!
//! The canvas used to be a page served over http, and its links were left to the webview.
//! As the application's own page it may not navigate anywhere but itself
//! (`nazar_shell::panes::canvas_may_navigate`), and a webview has no browser to hand a link
//! to, so the links need an opener — and an opener a page can hand any address to is a way to
//! start any program a URL handler names. So the page names a **link**, from a list of two,
//! and the address is this file's.

use std::process::{Command, Stdio};

use tauri::Webview;

/// The links the canvas may open, by the name it uses for them.
pub const LINKS: [(&str, &str); 2] = [
    ("repository", "https://github.com/xfurqan0/nazar"),
    (
        "usage",
        "https://github.com/xfurqan0/nazar#usage-limits-cost-and-context",
    ),
];

/// The address of a link the canvas may open, or `None`.
#[must_use]
pub fn address(link: &str) -> Option<&'static str> {
    LINKS
        .iter()
        .find(|(name, _)| *name == link)
        .map(|(_, address)| *address)
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn command(program: &str) -> Command {
    #[cfg(windows)]
    let mut command = Command::new(program);
    #[cfg(not(windows))]
    let command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Hand `url` to the machine's browser. Every program in the chain is the platform's own
/// URL handler, and the address is a constant: nothing the page sent reaches a command line.
fn open(url: &str) -> Result<(), String> {
    #[cfg(windows)]
    let chain: [(&str, Vec<&str>); 2] = [
        ("rundll32", vec!["url.dll,FileProtocolHandler", url]),
        ("explorer.exe", vec![url]),
    ];
    #[cfg(target_os = "macos")]
    let chain: [(&str, Vec<&str>); 1] = [("open", vec![url])];
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let chain: [(&str, Vec<&str>); 1] = [("xdg-open", vec![url])];

    for (program, args) in chain {
        if command(program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }
    Err(format!(
        "no opener on this machine could be started; the address is {url}"
    ))
}

/// Open one of [`LINKS`] in the machine's browser.
#[tauri::command]
pub fn open_link(webview: Webview, link: String) -> Result<(), String> {
    crate::webviews::from_canvas_page(&webview)?;
    let url = address(&link).ok_or_else(|| format!("\"{link}\" is not a link the canvas has"))?;
    open(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_links_have_an_address_and_both_are_the_repository() {
        assert_eq!(
            address("repository"),
            Some("https://github.com/xfurqan0/nazar")
        );
        assert!(
            address("usage")
                .unwrap()
                .starts_with("https://github.com/xfurqan0/nazar#")
        );
        for refused in [
            "",
            "https://example.com",
            "file:///C:/Windows",
            "Repository",
        ] {
            assert_eq!(address(refused), None, "{refused}");
        }
    }
}
