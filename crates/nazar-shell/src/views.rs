//! What the panes module's switches decide (N-WP26), with no window in sight.
//!
//! One window holds two webviews — the canvas and the grid of terminals — and N-WP26 gives
//! the person three ways to look at them and three switches. Everything the shell has to
//! *decide* about that is here, so it can be tested on three operating systems:
//!
//! * **which view** — [`PaneView`]: the canvas alone, the two side by side, or the grid
//!   alone, read tolerantly from `desktop.json`;
//! * **what a new terminal runs** — [`Agent`]: a shell, or a shell that starts `claude` or
//!   `codex` first, the two switches being one setting so they cannot both be on;
//! * **where each webview goes** — [`placement`], in whole pixels, and which one is left
//!   exactly where it was because it is hidden;
//! * **which webview gets the keyboard** — [`focus_target`], when the window is focused
//!   again and when the view changes.

/// How the window shows the canvas and the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaneView {
    /// The canvas fills the window; the grid is hidden and keeps running.
    Canvas,
    /// The canvas on the left half, the grid on the right — N-WP24's split.
    #[default]
    Split,
    /// The grid fills the window; the canvas is hidden and keeps running.
    Grid,
}

impl PaneView {
    /// Read a stored or requested value. Anything this build does not know is `None`, and
    /// the caller decides what that means: the default when reading a file, a refusal when
    /// a page asked for it.
    #[must_use]
    pub fn parse(value: &str) -> Option<PaneView> {
        match value {
            "canvas" => Some(PaneView::Canvas),
            "split" => Some(PaneView::Split),
            "grid" => Some(PaneView::Grid),
            _ => None,
        }
    }

    /// The word written to `desktop.json` and sent to both pages.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            PaneView::Canvas => "canvas",
            PaneView::Split => "split",
            PaneView::Grid => "grid",
        }
    }
}

/// What a new terminal starts besides its shell. One setting, not two booleans, so that
/// "turning one on turns the other off" (`docs/PANES.md`, "Decided") is a property of the
/// type rather than of whoever writes the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Agent {
    /// An empty shell: the default, and what every machine gets on install.
    #[default]
    None,
    /// `claude`, as the shell's first command.
    Claude,
    /// `codex`, as the shell's first command.
    Codex,
}

impl Agent {
    /// Read a stored or requested value; anything unknown is `None` for the caller to judge.
    #[must_use]
    pub fn parse(value: &str) -> Option<Agent> {
        match value {
            "none" => Some(Agent::None),
            "claude" => Some(Agent::Claude),
            "codex" => Some(Agent::Codex),
            _ => None,
        }
    }

    /// The word written to `desktop.json` and sent to both pages.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Agent::None => "none",
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
    }

    /// The command it starts, by name, resolved by the shell the way a person typing it
    /// would have it resolved. `None` for an empty shell.
    #[must_use]
    pub fn command(self) -> Option<&'static str> {
        match self {
            Agent::None => None,
            Agent::Claude => Some("claude"),
            Agent::Codex => Some("codex"),
        }
    }
}

/// A webview's place in the window's client area, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// Where the two webviews go. `None` is a webview that is **hidden and left exactly where
/// it was**: a hidden grid whose box does not change resizes no pseudo-terminal, which is
/// what makes "the canvas alone" cost the terminals nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// The canvas's webview.
    pub canvas: Option<Bounds>,
    /// The grid's webview.
    pub panes: Option<Bounds>,
}

/// Where each webview goes for `view` in a client area of `width` × `height`, in whole
/// pixels with no gap and no overlap. A window with no area — minimised — places nothing,
/// so restoring it does not start from two empty webviews.
#[must_use]
pub fn placement(view: PaneView, width: u32, height: u32) -> Option<Placement> {
    if width == 0 || height == 0 {
        return None;
    }
    let whole = Bounds {
        x: 0,
        y: 0,
        width,
        height,
    };
    Some(match view {
        PaneView::Canvas => Placement {
            canvas: Some(whole),
            panes: None,
        },
        PaneView::Grid => Placement {
            canvas: None,
            panes: Some(whole),
        },
        PaneView::Split => {
            let left = width / 2;
            Placement {
                canvas: Some(Bounds {
                    x: 0,
                    y: 0,
                    width: left,
                    height,
                }),
                panes: Some(Bounds {
                    x: i32::try_from(left).unwrap_or(i32::MAX),
                    y: 0,
                    width: width - left,
                    height,
                }),
            }
        }
    })
}

/// One of the two webviews, as far as the keyboard is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pane {
    /// The canvas's webview.
    #[default]
    Canvas,
    /// The grid's webview.
    Panes,
}

/// Which webview gets the keyboard: when the window is focused again, and when the view
/// changes.
///
/// `view` is `None` when the module is off, and the canvas is then the only webview there
/// is. With one webview visible it is that one, whatever was used last; side by side it is
/// the one the person was last in — WebView2 hands a window's focus to its own webview and
/// not to child webviews, so without this the keyboard would go nowhere after Alt+Tab
/// (N-WP22).
#[must_use]
pub fn focus_target(view: Option<PaneView>, last: Pane) -> Pane {
    match view {
        None | Some(PaneView::Canvas) => Pane::Canvas,
        Some(PaneView::Grid) => Pane::Panes,
        Some(PaneView::Split) => last,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_reads_its_three_words_and_nothing_else() {
        for view in [PaneView::Canvas, PaneView::Split, PaneView::Grid] {
            assert_eq!(PaneView::parse(view.as_str()), Some(view));
        }
        for odd in ["", "Split", "both", "terminals", " grid"] {
            assert_eq!(PaneView::parse(odd), None, "{odd:?}");
        }
        assert_eq!(PaneView::default(), PaneView::Split);
    }

    #[test]
    fn an_agent_reads_its_three_words_and_starts_only_what_it_names() {
        for agent in [Agent::None, Agent::Claude, Agent::Codex] {
            assert_eq!(Agent::parse(agent.as_str()), Some(agent));
        }
        for odd in ["", "Claude", "both", "claude codex", "cmd"] {
            assert_eq!(Agent::parse(odd), None, "{odd:?}");
        }
        assert_eq!(Agent::default(), Agent::None, "an empty shell on install");
        assert_eq!(Agent::None.command(), None);
        assert_eq!(Agent::Claude.command(), Some("claude"));
        assert_eq!(Agent::Codex.command(), Some("codex"));
    }

    #[test]
    fn side_by_side_tiles_the_window_and_alone_takes_all_of_it() {
        for (width, height) in [(1240, 820), (1241, 820), (1920, 1080), (1, 1), (3841, 2160)] {
            let split = placement(PaneView::Split, width, height).expect("an area");
            let (canvas, panes) = (split.canvas.expect("shown"), split.panes.expect("shown"));
            assert_eq!((canvas.x, canvas.y), (0, 0));
            assert_eq!(
                i64::from(canvas.x) + i64::from(canvas.width),
                i64::from(panes.x)
            );
            assert_eq!(canvas.width + panes.width, width, "{width}");
            assert_eq!((canvas.height, panes.height), (height, height));

            let whole = Bounds {
                x: 0,
                y: 0,
                width,
                height,
            };
            assert_eq!(
                placement(PaneView::Canvas, width, height),
                Some(Placement {
                    canvas: Some(whole),
                    panes: None
                })
            );
            assert_eq!(
                placement(PaneView::Grid, width, height),
                Some(Placement {
                    canvas: None,
                    panes: Some(whole)
                })
            );
        }
    }

    #[test]
    fn a_minimised_window_places_nothing() {
        for view in [PaneView::Canvas, PaneView::Split, PaneView::Grid] {
            assert_eq!(placement(view, 0, 820), None);
            assert_eq!(placement(view, 1240, 0), None);
        }
    }

    #[test]
    fn the_keyboard_goes_to_the_only_webview_shown_and_otherwise_to_the_last_one_used() {
        for last in [Pane::Canvas, Pane::Panes] {
            assert_eq!(focus_target(None, last), Pane::Canvas, "module off");
            assert_eq!(focus_target(Some(PaneView::Canvas), last), Pane::Canvas);
            assert_eq!(focus_target(Some(PaneView::Grid), last), Pane::Panes);
            assert_eq!(focus_target(Some(PaneView::Split), last), last);
        }
        assert_eq!(Pane::default(), Pane::Canvas);
    }
}
