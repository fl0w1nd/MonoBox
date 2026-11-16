//! The default component assets, the few Lucide icons the app uses beyond them, the app's own
//! icons, drawn for it (`assets/icons/<name>.svg`), and the app icon (`assets/logo/`).

use std::borrow::Cow;

use gpui_kit::assets::IconNamed;
use gpui_kit::{AssetSource, SharedString};

/// The app's own icons: a 16-unit grid, a 1.5 stroke, round caps and joins.
macro_rules! app_icons {
    ($($icon:ident => $file:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum AppIcon {
            $($icon,)*
        }

        impl AppIcon {
            const ALL: &[(&str, &[u8])] = &[$((concat!("icons/app/", $file, ".svg"), include_bytes!(concat!("../assets/icons/", $file, ".svg"))),)*];

            fn asset(self) -> (&'static str, &'static [u8]) {
                Self::ALL[self as usize]
            }
        }
    };
}

app_icons! {
    Overview => "overview",
    Connections => "connections",
    Logs => "logs",
    Proxies => "proxies",
    Profiles => "profiles",
    Core => "core",
    System => "system",
    About => "about",
    Download => "download",
    Upload => "upload",
    LocalProfile => "local-profile",
    Export => "export",
    ChooseFile => "choose-file",
}

impl IconNamed for AppIcon {
    fn path(self) -> SharedString {
        self.asset().0.into()
    }
}

/// The app icon as a full tile, for light and dark themes.
pub const LOGO: &str = "logo/app.svg";
pub const LOGO_DARK: &str = "logo/app-dark.svg";

/// The app icon's tile in light colors.
pub const LOGO_SVG: &[u8] = include_bytes!("../assets/logo/app.svg");

const LOGOS: &[(&str, &[u8])] = &[
    (LOGO, LOGO_SVG),
    (LOGO_DARK, include_bytes!("../assets/logo/app-dark.svg")),
];

/// The menu bar template image: black and alpha on a 16-unit square.
#[cfg(not(windows))]
pub const MENU_BAR_LOGO: &[u8] = include_bytes!("../assets/logo/menubar.svg");

gpui_kit::assets::icon_assets!(ExtraIcons, [Zap, Search, SlidersHorizontal, Network, Route, Layers, Server, Globe, FlaskConical, Clock, Boxes, ChevronsDownUp, ShieldCheck, Download, Power, EthernetPort, Cable, Box, ArrowDownWideNarrow, Trash, TextWrap, FileDown, ListFilter, Cloud, Pencil, Link, FileCode, CopyPlus, Braces, FilePlus, Cpu, PanelTop, Send, Gauge, Terminal, Unplug, AppWindowMac, FileCog, Rss, ListChecks, Lock, ChartNoAxesColumnIncreasing]);

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = AppIcon::ALL.iter().chain(LOGOS).find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.extend(AppIcon::ALL.iter().chain(LOGOS).map(|(p, _)| *p).filter(|p| p.starts_with(path)).map(SharedString::from));
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
