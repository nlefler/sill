//! The Sill Folder's rules for this side (SyncPlanner.swift: SyncNames, SyncPaths, SyncPolicy) and its words. This
//! computer lists its folder, the Mac plans, and each side does its own steps; the app's `sync` module has the disk.

use crate::files::{clean_name, split};
use unicode_normalization::UnicodeNormalization;

pub const FOLDER_NAME: &str = "Sill Folder";
pub const REMOVED_NAME: &str = "Removed from Sill Folder";
/// How many folders deep an item may be, itself counted, and a path's most bytes.
pub const MAX_DEPTH: usize = 9;
pub const MAX_PATH: usize = 400;
pub const MAX_FILE: u64 = 2_000_000_000;
pub const MAX_ENTRIES: usize = 1000;
pub const MAX_FOLDERS: usize = 250;
/// Seconds between looks at the folder, between listings whatever the looks see, and until a round without an answer is over.
pub const LOOK_EVERY: f64 = 5.0;
pub const LIST_EVERY: f64 = 300.0;
pub const ANSWER_WAIT: f64 = 15.0;
/// Until a listing that could not go is tried again.
pub const RETRY: f64 = 30.0;

/// The folder's state, for the line under its switch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SyncView {
    /// The Mac's Sill is from before the Sill Folder.
    Older,
    MacOff,
    #[default]
    Off,
    Unpaired,
    Waiting,
    Syncing,
    InSync { skipped: usize, unread: usize, folders: bool },
    /// The Mac's reason.
    Refused(String),
    Unreadable,
}

/// The line under Sync the Sill Folder. `folder`: where it is here.
pub fn line(s: &SyncView, mac: &str, folder: &str) -> String {
    let there = format!("Turn on Sync the Sill Folder with Devices in Sill\u{2019}s Settings on {mac}.");
    match s {
        SyncView::Older => format!("Update Sill on {mac} to sync a folder."),
        SyncView::MacOff => there,
        SyncView::Off => format!("Keeps {folder} the same as the Sill Folder on {mac} while connected."),
        SyncView::Unpaired => format!("Pair with {mac} to sync the folder."),
        SyncView::Waiting => format!("{folder} syncs with {mac} while connected."),
        SyncView::Syncing => format!("Syncing with {mac}\u{2026}"),
        SyncView::InSync { skipped, unread, folders } => {
            let mut l = format!("In sync with {mac}.");
            if *skipped > 0 {
                let items = if *skipped == 1 { "1 item is".into() } else { format!("{skipped} items are") };
                let what = if *folders { "links, aliases, packages, hidden files, files over 2 GB and folders more than 8 deep" } else { "folders, links, aliases, hidden files and files over 2 GB" };
                l += &format!(" {items} left out: {what} aren\u{2019}t synced.");
            }
            match unread {
                0 => {}
                1 => l += " 1 item can\u{2019}t be read now and syncs once it can.",
                n => l += &format!(" {n} items can\u{2019}t be read now and sync once they can."),
            }
            l
        }
        SyncView::Refused(why) => match why.as_str() {
            "locked" => format!("{mac} is locked. The folder syncs once it\u{2019}s unlocked."),
            "notPaired" => format!("Pair with {mac} to sync the folder."),
            "off" => there,
            "cantRead" => format!("The Sill Folder on {mac} can\u{2019}t be read now, so nothing syncs until it can."),
            "tooMany" => format!("The Sill Folder here or on {mac} holds more than 1,000 items or 250 folders, so nothing syncs."),
            _ => format!("Syncing with {mac}\u{2026}"),
        },
        SyncView::Unreadable => "The Sill Folder can\u{2019}t be read now, so nothing syncs until it can.".into(),
    }
}

/// One name of a path: what Sill would keep as it is, which leaves out hidden ones, `.` and `..`.
pub fn valid_name(name: &str) -> bool {
    let n: String = name.nfc().collect();
    clean_name(&n) == n
}

pub fn parts(path: &str) -> Vec<&str> {
    path.split('/').collect()
}

pub fn valid(path: &str, depth: usize) -> bool {
    let p = parts(path);
    path.len() <= MAX_PATH && p.len() <= depth && p.iter().all(|n| valid_name(n))
}

/// A Mac shows a folder with an extension as one thing (an app, a document): never synced.
pub fn package(name: &str) -> bool {
    let Some(ext) = split(name).1 else { return false };
    ext.bytes().all(|c| c.is_ascii_alphanumeric()) && ext.bytes().any(|c| c.is_ascii_alphabetic())
}

/// A folder is as deep as what it can hold: one less than a file.
pub fn valid_folder(path: &str, depth: usize) -> bool {
    valid(path, depth.saturating_sub(1)) && !package(parts(path).last().unwrap())
}

/// Two names of one key are one item to a Mac.
pub fn key(path: &str) -> String {
    path.nfc().collect::<String>().to_lowercase().nfc().collect()
}

pub fn inside(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|r| r.starts_with('/'))
}

pub fn last(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_path_may_be() {
        assert!(valid("Notes/a b.txt", MAX_DEPTH) && !valid("Notes/a.txt", 1));
        for bad in ["", "/a", "a/", "a//b", "../a", "a/..", ".hidden", "a/.b", "a\0b"] {
            assert!(!valid(bad, MAX_DEPTH), "{bad:?}");
        }
        assert!(!valid(&["a"; 10].join("/"), MAX_DEPTH) && valid(&["a"; 9].join("/"), MAX_DEPTH));
        assert!(valid_folder("Trip 2.0", MAX_DEPTH) && !valid_folder("Sketch.rtfd", MAX_DEPTH));
        assert!(!valid_folder("a", 1), "a round without folders has none");
    }

    #[test]
    fn one_key_for_what_a_mac_takes_as_one() {
        assert_eq!(key("E\u{301}t\u{e9}"), key("\u{e9}T\u{c9}"));
        assert_ne!(key("a"), key("b"));
        assert!(inside("a/b", "a") && !inside("ab", "a") && !inside("a", "a"));
    }

    #[test]
    fn the_line_counts() {
        let l = line(&SyncView::InSync { skipped: 1, unread: 2, folders: true }, "Mini", "~/Sill Folder");
        assert!(l.starts_with("In sync with Mini. 1 item is left out: links") && l.ends_with("2 items can\u{2019}t be read now and sync once they can."));
    }
}
