//! The daily time window in which code graphs are embedded in the background.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, NaiveTime, Utc};
use chrono_tz::Tz;

/// When background embedding may run without being asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexWindow {
    /// At any time.
    Always,
    /// Every day from `start` (inclusive) to `end` (exclusive), local time in `zone`. A window
    /// whose end lies before its start runs over midnight.
    Daily {
        start: NaiveTime,
        end: NaiveTime,
        zone: Tz,
    },
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WindowError {
    #[error("expected `always` or a window like `00:00-08:00`, got `{0}`")]
    Format(String),
    #[error("the window `{0}` is empty; start and end must differ")]
    Empty(String),
    #[error("unknown time zone `{0}`")]
    Zone(String),
}

impl IndexWindow {
    /// Parses `always` or `HH:MM-HH:MM` for the given IANA time zone, like `Europe/Berlin`.
    pub fn parse(window: &str, zone: &str) -> Result<Self, WindowError> {
        let window = window.trim();
        if window.eq_ignore_ascii_case("always") {
            return Ok(IndexWindow::Always);
        }
        let zone = Tz::from_str(zone.trim()).map_err(|_| WindowError::Zone(zone.to_owned()))?;
        let (start, end) = window
            .split_once('-')
            .ok_or_else(|| WindowError::Format(window.to_owned()))?;
        let time = |text: &str| {
            NaiveTime::parse_from_str(text.trim(), "%H:%M")
                .map_err(|_| WindowError::Format(window.to_owned()))
        };
        let (start, end) = (time(start)?, time(end)?);
        if start == end {
            return Err(WindowError::Empty(window.to_owned()));
        }
        Ok(IndexWindow::Daily { start, end, zone })
    }

    /// Local time the window opens each day, like `00:00`; none if it is always open.
    pub fn start_text(&self) -> Option<String> {
        match self {
            IndexWindow::Always => None,
            IndexWindow::Daily { start, .. } => Some(start.format("%H:%M").to_string()),
        }
    }

    /// Whether background embedding may run at `now`.
    pub fn contains(&self, now: DateTime<Utc>) -> bool {
        match *self {
            IndexWindow::Always => true,
            IndexWindow::Daily { start, end, zone } => {
                let local = now.with_timezone(&zone).time();
                if start < end {
                    start <= local && local < end
                } else {
                    local >= start || local < end
                }
            }
        }
    }
}

impl fmt::Display for IndexWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IndexWindow::Always => f.write_str("always"),
            IndexWindow::Daily { start, end, zone } => write!(
                f,
                "{}-{} {}",
                start.format("%H:%M"),
                end.format("%H:%M"),
                zone.name()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().to_utc()
    }

    #[test]
    fn night_window_follows_berlin_time_in_winter_and_summer() {
        let window = IndexWindow::parse("00:00-08:00", "Europe/Berlin").unwrap();
        // Winter: Berlin is UTC+1.
        assert!(window.contains(at("2026-12-02T23:00:00Z")));
        assert!(window.contains(at("2026-12-03T06:59:59Z")));
        assert!(!window.contains(at("2026-12-03T07:00:00Z")));
        assert!(!window.contains(at("2026-12-02T22:59:59Z")));
        // Summer: Berlin is UTC+2.
        assert!(window.contains(at("2026-07-01T22:00:00Z")));
        assert!(!window.contains(at("2026-07-02T06:00:00Z")));
    }

    #[test]
    fn window_over_midnight() {
        let window = IndexWindow::parse("22:00-06:00", "UTC").unwrap();
        assert!(window.contains(at("2026-12-02T23:30:00Z")));
        assert!(window.contains(at("2026-12-02T05:59:00Z")));
        assert!(!window.contains(at("2026-12-02T12:00:00Z")));
    }

    #[test]
    fn always_and_bad_input() {
        let always = IndexWindow::parse("Always", "nowhere").unwrap();
        assert!(always.contains(at("2026-12-02T12:00:00Z")));
        assert!(matches!(
            IndexWindow::parse("0-8", "UTC"),
            Err(WindowError::Format(_))
        ));
        assert!(matches!(
            IndexWindow::parse("08:00-08:00", "UTC"),
            Err(WindowError::Empty(_))
        ));
        assert!(matches!(
            IndexWindow::parse("00:00-08:00", "Mars/Base"),
            Err(WindowError::Zone(_))
        ));
    }

    #[test]
    fn display_round_trip() {
        let window = IndexWindow::parse("00:00-08:00", "Europe/Berlin").unwrap();
        assert_eq!(window.to_string(), "00:00-08:00 Europe/Berlin");
    }
}
