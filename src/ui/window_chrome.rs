use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

pub(super) struct WindowIcons;

const ICONS: [(&str, &[u8]); 4] = [
    (
        "icons/window-minimize.svg",
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M3 8h10" fill="none" stroke="currentColor" stroke-width="1.25"/></svg>"#,
    ),
    (
        "icons/window-maximize.svg",
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="3.5" y="3.5" width="9" height="9" rx=".6" fill="none" stroke="currentColor" stroke-width="1.25"/></svg>"#,
    ),
    (
        "icons/window-restore.svg",
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M6 3.5h6.5v6.5M3.5 6h6.5v6.5H3.5z" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round"/></svg>"#,
    ),
    (
        "icons/window-close.svg",
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="m4 4 8 8m0-8-8 8" fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/></svg>"#,
    ),
];

impl AssetSource for WindowIcons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find_map(|&(name, svg)| (name == path).then_some(Cow::Borrowed(svg))))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|&(name, _)| SharedString::from(name))
            .collect())
    }
}
