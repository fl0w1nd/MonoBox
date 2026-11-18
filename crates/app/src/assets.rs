//! The default component assets, the app's icons (`assets/icons/<name>.svg`), which also stand in for
//! the components' own Lucide icons, and the app icon (`assets/logo/`).

use std::borrow::Cow;

use gpui_kit::assets::{IconName, IconNamed};
use gpui_kit::{AssetSource, SharedString};

/// The app's Phosphor icon set: 256-unit grid, single-path fills.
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
    OverviewActive => "overview-active",
    Connections => "connections",
    ConnectionsActive => "connections-active",
    Logs => "logs",
    LogsActive => "logs-active",
    Proxies => "proxies",
    ProxiesActive => "proxies-active",
    Network => "network",
    NetworkActive => "network-active",
    Profiles => "profiles",
    ProfilesActive => "profiles-active",
    Core => "core",
    CoreActive => "core-active",
    System => "system",
    SystemActive => "system-active",
    About => "about",
    AboutActive => "about-active",
    Download => "download",
    Upload => "upload",
    LocalProfile => "local-profile",
    Cloud => "cloud",
    CloudFill => "cloud-fill",
    Plugs => "plugs",
    Globe => "globe",
    Key => "key",
    Copy => "copy",
    CaretUpDown => "caret-up-down",
    CaretRight => "caret-right",
    CaretDown => "caret-down",
    Refresh => "refresh",
    Plus => "plus",
    Pencil => "pencil",
    DotsThree => "dots-three",
    Braces => "braces",
    Import => "import",
    Export => "export",
    ChooseFile => "choose-file",
    Delete => "delete",
    Lightning => "lightning",
    Warning => "warning",
    Search => "search",
    Power => "power",
    AppWindow => "app-window",
    Filter => "filter",
    Sort => "sort",
    Lock => "lock",
    ListChecks => "list-checks",
    ArrowRight => "arrow-right",
    ArrowUp => "arrow-up",
    ArrowDown => "arrow-down",
    Route => "route",
    Stack => "stack",
    Server => "server",
    Link => "link",
    Flask => "flask",
    Clock => "clock",
    Cube => "cube",
    Sliders => "sliders",
    Send => "send",
    Terminal => "terminal",
    Disconnect => "disconnect",
    Cpu => "cpu",
    Duplicate => "duplicate",
    Rss => "rss",
    ChartBar => "chart-bar",
    Wrap => "wrap",
    Play => "play",
    Pause => "pause",
    CaretLeft => "caret-left",
    CaretUp => "caret-up",
    Close => "close",
    Check => "check",
    XCircle => "x-circle",
    CheckCircle => "check-circle",
    Info => "info",
    Minus => "minus",
    Eye => "eye",
    EyeSlash => "eye-slash",
    Spinner => "spinner",
    Inbox => "inbox",
    ExternalLink => "external-link",
    Tools => "tools",
    ToolsActive => "tools-active",
    Tailscale => "tailscale",
    TailscaleActive => "tailscale-active",
    Gauge => "gauge",
    ArrowsLeftRight => "arrows-left-right",
    QrCode => "qr-code",
    SignOut => "sign-out",
    Stop => "stop",
    File => "file",
    FileArrowUp => "file-arrow-up",
    Save => "save",
    Desktop => "desktop",
    DeviceMobile => "device-mobile",
    TrayArrowDown => "tray-arrow-down",
    Signpost => "signpost",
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

/// The components' Lucide icons and the app icons drawn in their place.
const STAND_INS: &[(IconName, AppIcon)] = &[
    (IconName::ChevronDown, AppIcon::CaretDown),
    (IconName::ChevronUp, AppIcon::CaretUp),
    (IconName::ChevronLeft, AppIcon::CaretLeft),
    (IconName::ChevronRight, AppIcon::CaretRight),
    (IconName::ChevronsUpDown, AppIcon::CaretUpDown),
    (IconName::Close, AppIcon::Close),
    (IconName::Check, AppIcon::Check),
    (IconName::CircleX, AppIcon::XCircle),
    (IconName::CircleCheck, AppIcon::CheckCircle),
    (IconName::Info, AppIcon::Info),
    (IconName::TriangleAlert, AppIcon::Warning),
    (IconName::Plus, AppIcon::Plus),
    (IconName::Minus, AppIcon::Minus),
    (IconName::Search, AppIcon::Search),
    (IconName::Copy, AppIcon::Copy),
    (IconName::Eye, AppIcon::Eye),
    (IconName::EyeOff, AppIcon::EyeSlash),
    (IconName::Loader, AppIcon::Spinner),
    (IconName::Inbox, AppIcon::Inbox),
    (IconName::ExternalLink, AppIcon::ExternalLink),
];

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = AppIcon::ALL.iter().chain(LOGOS).find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some((_, icon)) = STAND_INS.iter().find(|(lucide, _)| lucide.path() == path) {
            return Ok(Some(Cow::Borrowed(icon.asset().1)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(AppIcon::ALL.iter().chain(LOGOS).map(|(p, _)| *p).filter(|p| p.starts_with(path)).map(SharedString::from));
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
