//! The Desktop button (DesktopDisplays.swift): which of the Mac's displays it shows, and what a click sends.

use sill_proto::{StreamSource, WindowList};

/// Dots up to this many stops, a counter above.
pub const MAX_DOTS: i64 = 6;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopButton {
    /// "Desktop", "Desktop 2" or "Virtual".
    pub label: String,
    /// "Display 2 of 3, Studio Display".
    pub value: Option<String>,
    /// (the lit dot, how many), from 1; none while the Desktop does not stream.
    pub dots: Option<(i64, i64)>,
    /// "7/9", past [`MAX_DOTS`].
    pub counter: Option<String>,
    pub hint: Option<&'static str>,
    /// A click steps to the next display (kind 47) instead of picking the Desktop.
    pub steps: bool,
}

/// Where stop `n` is counted from: from the Virtual Desktop when sessions start on it.
fn place(n: i64, count: i64, virt: Option<i64>, virtual_first: bool) -> i64 {
    match virt {
        Some(v) if virtual_first && (1..=count).contains(&v) => (n - v + count) % count + 1,
        _ => n,
    }
}

/// `start_on_virtual`: this computer's switch.
pub fn button(l: &WindowList, start_on_virtual: bool) -> DesktopButton {
    let streams = l.active == StreamSource::Desktop;
    let returns = l.desktop_returns == Some(true);
    const RETURNS: &str = "Goes back from the full-screen app to the desktop.";
    let stops = l.desktop_displays.filter(|n| *n > 1).zip(l.desktop_display).filter(|(n, at)| (1..=*n).contains(at));
    let Some((count, n)) = stops else {
        return DesktopButton { label: "Desktop".into(), hint: returns.then_some(RETURNS), steps: returns, ..Default::default() };
    };
    let virt = l.desktop_virtual;
    let on_virtual = virt == Some(n);
    let at = place(n, count, virt, start_on_virtual && l.desktop_start.unwrap_or(0) >= 1);
    let name = l
        .desktop_display_names
        .as_ref()
        .filter(|names| names.len() as i64 == count)
        .map(|names| sill_net::safetext::label(&names[n as usize - 1], 64))
        .filter(|s| !s.is_empty());
    let value = match (on_virtual, name) {
        (true, _) => format!("Virtual Desktop, {at} of {count}"),
        (_, Some(name)) if at != n => format!("Display {n}, {name}, {at} of {count}"),
        (_, None) if at != n => format!("Display {n}, {at} of {count}"),
        (_, Some(name)) => format!("Display {n} of {count}, {name}"),
        (_, None) => format!("Display {n} of {count}"),
    };
    DesktopButton {
        label: if on_virtual { "Virtual".into() } else { format!("Desktop {n}") },
        value: Some(value),
        dots: (streams && count <= MAX_DOTS).then_some((at, count)),
        counter: (streams && count > MAX_DOTS).then(|| format!("{at}/{count}")),
        hint: Some(if returns { RETURNS } else if streams { "Shows the next display." } else { "Shows the Mac\u{2019}s desktop." }),
        steps: streams || returns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(displays: i64, at: i64) -> WindowList {
        WindowList { active: StreamSource::Desktop, desktop_displays: Some(displays), desktop_display: Some(at), ..Default::default() }
    }

    #[test]
    fn one_display_or_an_older_mac_is_the_plain_button() {
        for l in [WindowList::default(), list(1, 1), list(3, 0), list(3, 4)] {
            let b = button(&l, false);
            assert_eq!((b.label.as_str(), b.steps, b.dots), ("Desktop", false, None));
        }
        let b = button(&WindowList { desktop_returns: Some(true), ..Default::default() }, false);
        assert!(b.steps && b.hint.unwrap().starts_with("Goes back"));
    }

    #[test]
    fn it_counts_the_stops() {
        let mut l = list(3, 2);
        l.desktop_display_names = Some(vec!["A".into(), "Studio".into(), "V".into()]);
        l.desktop_virtual = Some(3);
        let b = button(&l, false);
        assert_eq!((b.label.as_str(), b.value.as_deref(), b.dots, b.steps), ("Desktop 2", Some("Display 2 of 3, Studio"), Some((2, 3)), true));
        l.desktop_display = Some(3);
        assert_eq!(button(&l, false).label, "Virtual");
        // Counted from the Virtual Desktop when sessions start there, and the Mac takes that.
        l.desktop_start = Some(1);
        assert_eq!(button(&l, true).value.as_deref(), Some("Virtual Desktop, 1 of 3"));
        l.desktop_display = Some(1);
        assert_eq!(button(&l, true).value.as_deref(), Some("Display 1, A, 2 of 3"));
        l.active = StreamSource::Window(4);
        let b = button(&l, false);
        assert_eq!((b.dots, b.steps), (None, false), "from a window it picks the Desktop");
        assert_eq!(button(&list(9, 7), false).counter.as_deref(), Some("7/9"));
    }
}
