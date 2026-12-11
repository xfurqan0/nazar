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

/// Where the keyboard is, as each webview's WebView2 controller reports it: which webview
/// holds it now, if either does, and which one held it last.
///
/// **Why the shell has to know who holds it, and not only who held it last.** In Tauri's
/// multiwebview mode a webview taking the keyboard while none had it is reported to the
/// window as `Focused(true)`, the same event a window brought back by Alt+Tab gets. N-WP26
/// gave the keyboard back on every `Focused(true)`, and giving it to the webview that already
/// held it made WebView2 report it lost and taken again — another `Focused(true)`; the grid's
/// page saw 250 to 300 focus and blur events a second for as long as the window was open,
/// the terminal's cursor blinked throughout, and every key typed was lost in the churn
/// (`docs/PROJECT.md` §8, the typing fix). So the keyboard is given only when no webview holds it — the window
/// itself has it, after Alt+Tab, a click on the taskbar or a restore from the tray.
///
/// The window's own focus is no guide either: a child webview holding the keyboard is
/// exactly when the top-level window does *not* have it, so "only while the window is
/// focused" was never true while the person was in either page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Keyboard {
    holder: Option<Pane>,
    last: Pane,
}

impl Keyboard {
    /// `pane` took the keyboard. In multiwebview mode the webview taking it reports that
    /// before the one losing it reports the loss.
    pub fn got(&mut self, pane: Pane) {
        self.holder = Some(pane);
        self.last = pane;
    }

    /// `pane` lost the keyboard: to the other webview — already recorded, so nothing
    /// changes — or to another application, and then neither holds it.
    pub fn lost(&mut self, pane: Pane) {
        if self.holder == Some(pane) {
            self.holder = None;
        }
    }

    /// The webview that holds the keyboard now, if either does.
    #[must_use]
    pub fn holder(&self) -> Option<Pane> {
        self.holder
    }

    /// The webview that held it last.
    #[must_use]
    pub fn last(&self) -> Pane {
        self.last
    }

    /// The window was reported focused: the webview to give the keyboard to, or `None` when
    /// one already holds it — the report came from that webview taking it, and giving it
    /// again is what looped.
    #[must_use]
    pub fn on_window_focused(&self, view: Option<PaneView>) -> Option<Pane> {
        match self.holder {
            Some(_) => None,
            None => Some(focus_target(view, self.last)),
        }
    }

    /// The view changed, or a jump wants the keyboard in `wanted`: the webview to move it to,
    /// or `None` when it is already there. Asked only while the application has the keyboard
    /// (`holder` set, or the window itself focused), so a change never takes the foreground.
    #[must_use]
    pub fn move_to(&self, wanted: Pane) -> Option<Pane> {
        (self.holder != Some(wanted)).then_some(wanted)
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

    /// The typing fix: the report of a webview taking the keyboard is never answered by
    /// giving it the keyboard again. N-WP26 answered every `Focused(true)`, and the grid's
    /// webview lost and took the keyboard about a hundred times a second.
    #[test]
    fn a_webview_that_holds_the_keyboard_is_not_given_it_again() {
        let mut keyboard = Keyboard::default();
        // The person clicks into a terminal: WebView2 reports it, and Tauri reports the
        // window focused because no webview held the keyboard before.
        keyboard.got(Pane::Panes);
        for view in [
            None,
            Some(PaneView::Canvas),
            Some(PaneView::Split),
            Some(PaneView::Grid),
        ] {
            assert_eq!(keyboard.on_window_focused(view), None, "{view:?}");
        }
        // A click from the grid into the canvas: the canvas reports first, then the grid.
        keyboard.got(Pane::Canvas);
        keyboard.lost(Pane::Panes);
        assert_eq!(keyboard.holder(), Some(Pane::Canvas));
        assert_eq!(keyboard.on_window_focused(Some(PaneView::Split)), None);
    }

    #[test]
    fn after_alt_tab_the_keyboard_goes_back_where_it_was() {
        let mut keyboard = Keyboard::default();
        keyboard.got(Pane::Panes);
        // Another application takes the keyboard: the grid reports the loss.
        keyboard.lost(Pane::Panes);
        assert_eq!(keyboard.holder(), None);
        assert_eq!(keyboard.last(), Pane::Panes);
        // Alt+Tab back: the window has it, no webview does.
        assert_eq!(
            keyboard.on_window_focused(Some(PaneView::Split)),
            Some(Pane::Panes)
        );
        assert_eq!(
            keyboard.on_window_focused(Some(PaneView::Canvas)),
            Some(Pane::Canvas)
        );
        assert_eq!(keyboard.on_window_focused(None), Some(Pane::Canvas));
        // A loss reported by the webview that does not hold it changes nothing.
        keyboard.got(Pane::Canvas);
        keyboard.lost(Pane::Panes);
        assert_eq!(keyboard.holder(), Some(Pane::Canvas));
    }

    #[test]
    fn a_view_change_or_a_jump_moves_the_keyboard_only_when_it_is_elsewhere() {
        let mut keyboard = Keyboard::default();
        keyboard.got(Pane::Canvas);
        assert_eq!(keyboard.move_to(Pane::Panes), Some(Pane::Panes));
        assert_eq!(keyboard.move_to(Pane::Canvas), None);
        keyboard.got(Pane::Panes);
        assert_eq!(keyboard.move_to(Pane::Panes), None);
        keyboard.lost(Pane::Panes);
        assert_eq!(keyboard.move_to(Pane::Panes), Some(Pane::Panes));
    }
}
