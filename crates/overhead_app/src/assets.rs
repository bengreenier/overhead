//! Icons compiled into the binary, served to gpui's `svg()` by path.
//!
//! `icons/git.svg`: the Git logo by Jason Long, CC BY 3.0
//! (<https://git-scm.com/downloads/logos>).

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

const ICONS: &[(&str, &[u8])] = &[("icons/git.svg", include_bytes!("../assets/icons/git.svg"))];

/// The Git logo, for `svg().path(..)`.
pub const GIT_ICON: &str = "icons/git.svg";

/// Git's orange (`#f03c2e`); svg() draws icons in one colour.
pub const GIT_ORANGE: u32 = 0xf03c2e;

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| (*p).into())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_icon_is_served() {
        let svg = Assets.load(GIT_ICON).unwrap().unwrap();
        assert!(svg.starts_with(b"<svg"));
        assert!(Assets.load("icons/nope.svg").unwrap().is_none());
    }
}
