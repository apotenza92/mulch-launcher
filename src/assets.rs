//! The UI kit's built-in assets, plus a filled play icon of our own, based on
//! Lucide's (see `assets/icons/LICENSE-LUCIDE`), and Lucide's monitor (for the
//! theme button), open folder (for showing an added game in File Explorer),
//! pin (outline and filled, for pinning a game) and trash (for uninstalling a
//! game).

use gpui_kit::{AssetSource, SharedString};
use std::borrow::Cow;

pub struct Assets;

const OWN: &[(&str, &[u8])] = &[
    ("mulch/play-filled.svg", include_bytes!("../assets/icons/play-filled.svg")),
    ("mulch/folder-open.svg", include_bytes!("../assets/icons/folder-open.svg")),
    ("mulch/pin.svg", include_bytes!("../assets/icons/pin.svg")),
    ("mulch/sort.svg", include_bytes!("../assets/icons/sort.svg")),
    ("mulch/settings.svg", include_bytes!("../assets/icons/settings.svg")),
    ("mulch/download.svg", include_bytes!("../assets/icons/download.svg")),
    ("mulch/clock.svg", include_bytes!("../assets/icons/clock.svg")),
    ("mulch/pin-filled.svg", include_bytes!("../assets/icons/pin-filled.svg")),
    ("mulch/trash.svg", include_bytes!("../assets/icons/trash.svg")),
];

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        match OWN.iter().find(|(own, _)| *own == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            None => gpui_kit::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}
