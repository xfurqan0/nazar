//! Which source the quota strip is drawn from, and what it says. The port of
//! `packages/core/src/quota.ts`.
//!
//! There are two sources, they do not overlap, and one is strictly better:
//!
//! | | five-hour | weekly | model-scoped weekly | Codex |
//! |---|---|---|---|---|
//! | a status-line capture | yes | yes | **no** | no |
//! | `~/.nazar/limits.json` | yes | yes | yes (detailed mode) | yes |
//!
//! So the precedence is `limits.json` > the newest capture > nothing, and the strip is
//! hidden outright in the third case. It is **never a merge**: two sources disagreeing by a
//! percent because they were read seconds apart would put two numbers for one window on
//! one strip.
//!
//! "The newest capture" and not "this session's capture", because quota is a property of
//! the account: three sessions report the same two windows, and the freshest reading wins.
//! Nothing here is derived-and-stored; remaining time, age and severity are computed where
//! they are drawn.

use crate::limits_file::{LimitsScan, binding_window};
use crate::model::{Quota, QuotaProvider, QuotaSource, QuotaWindow};
use crate::statusline_captures::{
    CaptureRateWindow, CaptureScan, StatuslineCapture, capture_age_source, newest_capture,
};

/// Minutes in the five-hour window the status line reports.
pub const FIVE_HOUR_MINUTES: f64 = 300.0;

/// Minutes in the weekly window the status line reports.
pub const SEVEN_DAY_MINUTES: f64 = 10_080.0;

/// Windows across every provider: whether a source says anything at all.
#[must_use]
pub fn window_count(providers: &[QuotaProvider]) -> usize {
    providers
        .iter()
        .map(|provider| provider.windows.len())
        .sum()
}

/// A Claude provider block built from one capture's `rate_limits`.
///
/// Only the two windows the payload carries; `spend_limit` is not a usage window and is not
/// drawn. There is no `plan`: the payload names no subscription, and guessing one would be
/// inventing a fact.
#[must_use]
pub fn quota_from_capture(capture: &StatuslineCapture) -> Option<Quota> {
    let limits = capture.rate_limits?;
    let mut windows = Vec::new();
    let mut add = |key: &str, minutes: f64, window: Option<CaptureRateWindow>| {
        let Some(window) = window else { return };
        windows.push(QuotaWindow {
            key: key.to_owned(),
            // The status line reports a window or drops it: a window that is here was read.
            state: "ok".to_owned(),
            window_minutes: Some(minutes),
            percent: window.percent,
            resets_at: window.resets_at,
            ..QuotaWindow::default()
        });
    };
    add("five_hour", FIVE_HOUR_MINUTES, limits.five_hour);
    add("seven_day", SEVEN_DAY_MINUTES, limits.seven_day);
    if windows.is_empty() {
        return None;
    }

    let at = capture_age_source(capture);
    let provider = QuotaProvider {
        name: "claude".to_owned(),
        configured: true,
        source: Some("statusline".to_owned()),
        source_at: at,
        binding: binding_window(&windows),
        windows,
        plan: None,
    };
    Some(Quota {
        source: QuotaSource::Statusline,
        updated_at: at,
        providers: vec![provider],
    })
}

/// Pick the source and build the strip's data, or `None` for "nothing to draw".
///
/// `limits.json` wins whenever it parsed **and carries at least one window**: a document
/// that happens to describe nothing (`claude: {configured: false}` and no Codex block) must
/// not hide a capture that describes something.
#[must_use]
pub fn select_quota(limits: &LimitsScan, captures: &CaptureScan) -> Option<Quota> {
    if let Some(document) = &limits.document {
        if window_count(&document.providers) > 0 {
            return Some(Quota {
                source: QuotaSource::LimitsJson,
                updated_at: document.updated_at.or(limits.file_at),
                providers: document.providers.clone(),
            });
        }
    }
    quota_from_capture(newest_capture(captures)?)
}

#[cfg(test)]
mod tests {
    //! `packages/core/test/quota.test.ts`, under the same names.

    use super::*;
    use crate::limits_file::LimitsDocument;
    use crate::statusline_captures::CaptureRateLimits;

    const NOW: f64 = 1_788_756_000_000.0;

    fn captures(list: Vec<StatuslineCapture>) -> CaptureScan {
        CaptureScan::with_captures(true, list)
    }

    fn capture(id: &str, at: f64, limits: CaptureRateLimits) -> StatuslineCapture {
        StatuslineCapture {
            session_id: id.into(),
            captured_at: Some(at),
            rate_limits: Some(limits),
            ..StatuslineCapture::default()
        }
    }

    fn rate(percent: f64, resets_at: Option<f64>) -> Option<CaptureRateWindow> {
        Some(CaptureRateWindow {
            percent: Some(percent),
            resets_at,
        })
    }

    fn no_captures() -> CaptureScan {
        CaptureScan::default()
    }

    fn no_limits() -> LimitsScan {
        LimitsScan::default()
    }

    fn limits_with(percent: f64) -> LimitsScan {
        LimitsScan {
            configured: true,
            file_at: Some(NOW),
            error: None,
            document: Some(LimitsDocument {
                schema_version: 1.0,
                updated_at: Some(NOW - 1000.0),
                providers: vec![QuotaProvider {
                    name: "claude".into(),
                    configured: true,
                    source: Some("endpoint".into()),
                    source_at: Some(NOW - 2000.0),
                    binding: Some("seven_day".into()),
                    windows: vec![QuotaWindow {
                        key: "seven_day".into(),
                        state: "ok".into(),
                        percent: Some(percent),
                        window_minutes: Some(10_080.0),
                        ..QuotaWindow::default()
                    }],
                    plan: None,
                }],
            }),
        }
    }

    #[test]
    fn nothing_installed_means_no_strip_at_all() {
        assert_eq!(select_quota(&no_limits(), &no_captures()), None);
    }

    #[test]
    fn a_capture_alone_gives_the_two_windows_the_status_line_can_see() {
        let quota = select_quota(
            &no_limits(),
            &captures(vec![capture(
                "a",
                NOW - 4000.0,
                CaptureRateLimits {
                    five_hour: rate(12.0, Some(NOW + 3_600_000.0)),
                    seven_day: rate(31.0, Some(NOW + 86_400_000.0)),
                    spend_limit: None,
                },
            )]),
        )
        .unwrap();
        assert_eq!(quota.source, QuotaSource::Statusline);
        assert_eq!(quota.providers.len(), 1);
        let keys: Vec<&str> = quota.providers[0]
            .windows
            .iter()
            .map(|w| w.key.as_str())
            .collect();
        assert_eq!(keys, ["five_hour", "seven_day"]);
        assert_eq!(quota.providers[0].binding.as_deref(), Some("seven_day"));
        assert_eq!(
            quota.providers[0].plan, None,
            "the payload carries no plan name"
        );
        assert_eq!(quota.providers[0].windows[0].window_minutes, Some(300.0));
    }

    #[test]
    fn limits_json_wins_over_a_capture_and_is_never_merged_with_it() {
        let quota = select_quota(
            &limits_with(18.0),
            &captures(vec![capture(
                "a",
                NOW,
                CaptureRateLimits {
                    seven_day: rate(99.0, None),
                    five_hour: rate(44.0, None),
                    spend_limit: None,
                },
            )]),
        )
        .unwrap();
        assert_eq!(quota.source, QuotaSource::LimitsJson);
        assert_eq!(
            window_count(&quota.providers),
            1,
            "the capture contributed nothing, not even a window"
        );
        assert_eq!(quota.providers[0].windows[0].percent, Some(18.0));
    }

    #[test]
    fn a_limits_file_that_describes_nothing_does_not_hide_a_capture_that_does() {
        let empty = LimitsScan {
            configured: true,
            document: Some(LimitsDocument {
                schema_version: 1.0,
                updated_at: None,
                providers: vec![QuotaProvider {
                    name: "claude".into(),
                    configured: false,
                    ..QuotaProvider::default()
                }],
            }),
            ..LimitsScan::default()
        };
        let quota = select_quota(
            &empty,
            &captures(vec![capture(
                "a",
                NOW,
                CaptureRateLimits {
                    seven_day: rate(7.0, None),
                    ..CaptureRateLimits::default()
                },
            )]),
        );
        assert_eq!(quota.map(|q| q.source), Some(QuotaSource::Statusline));
    }

    #[test]
    fn the_newest_capture_is_the_one_that_speaks_for_the_account() {
        let quota = select_quota(
            &no_limits(),
            &captures(vec![
                capture(
                    "old",
                    NOW - 60_000.0,
                    CaptureRateLimits {
                        seven_day: rate(10.0, None),
                        ..CaptureRateLimits::default()
                    },
                ),
                capture(
                    "new",
                    NOW - 1_000.0,
                    CaptureRateLimits {
                        seven_day: rate(14.0, None),
                        ..CaptureRateLimits::default()
                    },
                ),
            ]),
        )
        .unwrap();
        assert_eq!(quota.providers[0].windows[0].percent, Some(14.0));
    }

    #[test]
    fn a_capture_with_no_rate_limits_is_not_a_quota_source() {
        let costed = StatuslineCapture {
            session_id: "a".into(),
            captured_at: Some(NOW),
            cost_usd: Some(4.0),
            ..StatuslineCapture::default()
        };
        assert_eq!(select_quota(&no_limits(), &captures(vec![costed])), None);
        let bare = StatuslineCapture {
            session_id: "a".into(),
            ..StatuslineCapture::default()
        };
        assert_eq!(quota_from_capture(&bare), None);
    }

    #[test]
    fn spend_limit_is_captured_but_not_drawn_it_is_not_a_usage_window() {
        let quota = quota_from_capture(&capture(
            "a",
            NOW,
            CaptureRateLimits {
                five_hour: rate(3.0, None),
                spend_limit: rate(90.0, None),
                seven_day: None,
            },
        ))
        .unwrap();
        let keys: Vec<&str> = quota.providers[0]
            .windows
            .iter()
            .map(|w| w.key.as_str())
            .collect();
        assert_eq!(keys, ["five_hour"]);
    }
}
