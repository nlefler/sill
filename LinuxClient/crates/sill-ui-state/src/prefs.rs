//! This computer's own switches: kept in a file, never sent to a Mac as settings.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How the Apps list is ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppOrder {
    #[default]
    Name,
    Used,
    Updated,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub share_clipboard: bool,
    /// Include Images: off unless turned on, as on iPhone.
    pub clipboard_images: bool,
    /// Bring Windows to the Desktop, and Fill the Desktop under it.
    pub bring_to_desktop: bool,
    pub bring_fill: bool,
    /// The bring switch took the Mac's old "open apps on the Virtual Desktop" once.
    pub bring_seeded: bool,
    pub start_on_virtual: bool,
    pub game_controllers: bool,
    /// Ask before taking files the Mac offers.
    pub ask_before_files: bool,
    /// The Mac's sound is silent on this computer alone.
    pub mute_sound: bool,
    /// Fingers go to the Mac as fingers, where it has a touchscreen for them.
    pub native_touch: bool,
    /// Keep the Sill Folder here the same as the Mac's.
    pub sync_folder: bool,
    /// The camera's picture goes flipped left to right.
    pub mirror_camera: bool,
    pub app_order: AppOrder,
    /// Bundle IDs, in the order they were added.
    pub favorites: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            share_clipboard: true,
            clipboard_images: false,
            bring_to_desktop: true,
            bring_fill: true,
            bring_seeded: false,
            start_on_virtual: false,
            game_controllers: false,
            ask_before_files: true,
            mute_sound: false,
            native_touch: true,
            sync_folder: false,
            mirror_camera: false,
            app_order: AppOrder::Name,
            favorites: vec![],
        }
    }
}

impl Prefs {
    pub fn default_path() -> Option<PathBuf> {
        sill_net::identity::default_dir().map(|d| d.join("preferences.json"))
    }

    /// The defaults when there is no file, or it is not one of ours.
    pub fn load(path: &Path) -> Prefs {
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let part = path.with_extension("json.part");
        std::fs::write(&part, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&part, path)
    }
}

/// A switch or choice the person changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrefPick {
    ShareClipboard(bool),
    ClipboardImages(bool),
    BringToDesktop(bool),
    BringFill(bool),
    StartOnVirtual(bool),
    GameControllers(bool),
    AskBeforeFiles(bool),
    MuteSound(bool),
    NativeTouch(bool),
    SyncFolder(bool),
    MirrorCamera(bool),
    AppOrder(AppOrder),
    /// Add the app to the favorites, or take it out.
    Favorite(String),
}

impl Prefs {
    pub fn apply(&mut self, p: &PrefPick) {
        match p {
            PrefPick::ShareClipboard(v) => self.share_clipboard = *v,
            PrefPick::ClipboardImages(v) => self.clipboard_images = *v,
            PrefPick::BringToDesktop(v) => (self.bring_to_desktop, self.bring_seeded) = (*v, true),
            PrefPick::BringFill(v) => self.bring_fill = *v,
            PrefPick::StartOnVirtual(v) => self.start_on_virtual = *v,
            PrefPick::GameControllers(v) => self.game_controllers = *v,
            PrefPick::AskBeforeFiles(v) => self.ask_before_files = *v,
            PrefPick::MuteSound(v) => self.mute_sound = *v,
            PrefPick::NativeTouch(v) => self.native_touch = *v,
            PrefPick::SyncFolder(v) => self.sync_folder = *v,
            PrefPick::MirrorCamera(v) => self.mirror_camera = *v,
            PrefPick::AppOrder(v) => self.app_order = *v,
            PrefPick::Favorite(b) => match self.favorites.iter().position(|f| f == b) {
                Some(i) => {
                    self.favorites.remove(i);
                }
                None => self.favorites.push(b.clone()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_from_before_or_after_still_reads() {
        let p: Prefs = serde_json::from_str(r#"{"shareClipboard":false,"later":[1],"appOrder":"used"}"#).unwrap();
        assert!(!p.share_clipboard && p.bring_to_desktop && p.app_order == AppOrder::Used);
        let dir = std::env::temp_dir().join(format!("sill-prefs-{}", std::process::id()));
        let path = dir.join("preferences.json");
        assert_eq!(Prefs::load(&path), Prefs::default());
        p.save(&path).unwrap();
        assert_eq!(Prefs::load(&path), p);
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(Prefs::load(&path), Prefs::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn favorites_toggle() {
        let mut p = Prefs::default();
        p.apply(&PrefPick::Favorite("a".into()));
        p.apply(&PrefPick::Favorite("b".into()));
        p.apply(&PrefPick::Favorite("a".into()));
        assert_eq!(p.favorites, ["b"]);
    }
}
