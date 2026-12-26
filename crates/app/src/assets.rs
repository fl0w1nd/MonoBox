use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use gpui_kit::assets::{IconName, IconNamed};
use gpui_kit::{App, AssetSource, DevicePixels, ImageCacheError, ImageSource, RenderImage, SharedString, SvgSize, size};
use rust_embed::RustEmbed;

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
    Sidebar => "sidebar",
    SidebarPane => "sidebar-pane",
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
    GlobeActive => "globe-active",
    Copy => "copy",
    Stethoscope => "stethoscope",
    Pulse => "pulse",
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
    WebDashboard => "web-dashboard",
    Filter => "filter",
    Sort => "sort",
    Lock => "lock",
    ListBullets => "list-bullets",
    ListChecks => "list-checks",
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
    MinusCircle => "minus-circle",
    PlusCircle => "plus-circle",
    Eye => "eye",
    EyeSlash => "eye-slash",
    Spinner => "spinner",
    Inbox => "inbox",
    ExternalLink => "external-link",
    Github => "github",
    Shield => "shield",
    ShieldCheck => "shield-check",
    SystemProxy => "system-proxy",
    Tools => "tools",
    ToolsActive => "tools-active",
    Tailscale => "tailscale",
    TailscaleActive => "tailscale-active",
    Gauge => "gauge",
    Robot => "robot",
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
    ServiceYoutube => "service-youtube",
    ServiceChatgpt => "service-openai",
    ServiceClaude => "service-claude",
    ServiceGemini => "service-gemini",
    ServiceNetflix => "service-netflix",
    ServiceDisneyPlus => "service-disneyplus",
    ServicePrimeVideo => "service-primevideo",
    ServiceSpotify => "service-spotify",
    ServiceTiktok => "service-tiktok",
    ServiceDiscord => "service-discord",
    ServiceBilibili => "service-bilibili",
}

impl IconNamed for AppIcon {
    fn path(self) -> SharedString {
        self.asset().0.into()
    }
}

const LOGO_SVG: &[u8] = include_bytes!("../assets/logo/app.svg");

#[cfg(windows)]
pub const LOGO_SMALL_SVG: &[u8] = include_bytes!("../assets/logo/app-small.svg");

const LOGO_DARK_SVG: &[u8] = include_bytes!("../assets/logo/app-dark.svg");

pub fn logo(dark: bool, side: f32) -> ImageSource {
    svg_image(Artwork::Logo { dark }, side)
}

#[derive(RustEmbed)]
#[folder = "assets/flags"]
#[include = "*.svg"]
struct Flags;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Flag([u8; 2]);

impl Flag {
    pub fn new(alpha2: &str) -> Option<Self> {
        let code = <[u8; 2]>::try_from(alpha2.as_bytes()).ok()?.map(|letter| letter.to_ascii_lowercase());
        Flags::get(&Self(code).file()).map(|_| Self(code))
    }

    fn file(self) -> String {
        self.0.into_iter().map(char::from).chain(".svg".chars()).collect()
    }

    fn outlined_svg(self) -> Cow<'static, [u8]> {
        const OUTLINE: &[u8] = br##"<rect x=".6" y="5.6" width="34.8" height="24.8" rx="3.4" fill="none" stroke="#000" stroke-opacity=".2" stroke-width="1.2"/></svg>"##;
        const OTHER_SHAPES: [&[u8; 2]; 4] = [b"be", b"ch", b"np", b"va"];
        let svg = Flags::get(&self.file()).expect("flag artwork").data;
        match svg.trim_ascii_end().strip_suffix(b"</svg>") {
            Some(artwork) if !OTHER_SHAPES.contains(&&self.0) => [artwork, OUTLINE].concat().into(),
            _ => svg,
        }
    }
}

fn leading_flag(text: &str) -> Option<(Flag, &str)> {
    let mut chars = text.chars();
    let mut letter = || chars.next().filter(|c| ('🇦'..='🇿').contains(c)).map(|c| (u32::from(c) - u32::from('🇦')) as u8 + b'a');
    let code = [letter()?, letter()?];
    let flag = Flag::new(std::str::from_utf8(&code).ok()?)?;
    Some((flag, chars.as_str()))
}

pub fn split_flag(text: &str) -> Option<(Flag, &str)> {
    leading_flag(text).map(|(flag, rest)| (flag, rest.trim_start()))
}

pub const FLAG_SPACE: char = '\u{3000}';

pub fn space_flags(text: &str) -> (String, Vec<(usize, Flag)>) {
    let (mut spaced, mut flags, mut rest) = (String::with_capacity(text.len()), Vec::new(), text);
    while let Some(next) = rest.chars().next() {
        if let Some((flag, after)) = leading_flag(rest) {
            spaced.push(FLAG_SPACE);
            flags.push((spaced.len(), flag));
            rest = after;
        } else {
            spaced.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    (spaced, flags)
}

pub fn flag_image(flag: Flag, side: f32) -> ImageSource {
    svg_image(Artwork::Flag(flag), side)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Artwork {
    Logo { dark: bool },
    Flag(Flag),
}

impl Artwork {
    fn svg(self) -> Cow<'static, [u8]> {
        match self {
            Artwork::Logo { dark: true } => LOGO_DARK_SVG.into(),
            Artwork::Logo { dark: false } => LOGO_SVG.into(),
            Artwork::Flag(flag) => flag.outlined_svg(),
        }
    }
}

// GPUI rasterizes SVG image sources at twice their intrinsic size.
fn svg_image(artwork: Artwork, side: f32) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        let device = (side * window.scale_factor()).round().max(1.) as i32;
        Some(raster(artwork, device, cx))
    }))
}

type Rasters = HashMap<(Artwork, i32), Arc<RenderImage>>;

fn raster(artwork: Artwork, device: i32, cx: &App) -> Result<Arc<RenderImage>, ImageCacheError> {
    static RASTERS: LazyLock<Mutex<Rasters>> = LazyLock::new(Mutex::default);
    let mut rasters = RASTERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(image) = rasters.get(&(artwork, device)) {
        return Ok(image.clone());
    }
    let renderer = cx.svg_renderer();
    let svg = renderer.parse_svg(&artwork.svg())?;
    let image = renderer.render_parsed(&svg, SvgSize::ExactSize(size(DevicePixels(device), DevicePixels(device))))?;
    rasters.insert((artwork, device), image.clone());
    Ok(image)
}

#[cfg(not(windows))]
pub const MENU_BAR_LOGO: &[u8] = include_bytes!("../assets/logo/menubar.svg");

const STAND_INS: &[(IconName, AppIcon)] = &[
    (IconName::ChevronDown, AppIcon::CaretDown),
    (IconName::ChevronUp, AppIcon::CaretUp),
    (IconName::ChevronLeft, AppIcon::CaretLeft),
    (IconName::ChevronRight, AppIcon::CaretRight),
    (IconName::ChevronsUpDown, AppIcon::CaretUpDown),
    (IconName::ArrowUp, AppIcon::ArrowUp),
    (IconName::ArrowDown, AppIcon::ArrowDown),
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
        if let Some((_, bytes)) = AppIcon::ALL.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some((_, icon)) = STAND_INS.iter().find(|(lucide, _)| lucide.path() == path) {
            return Ok(Some(Cow::Borrowed(icon.asset().1)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(AppIcon::ALL.iter().map(|(p, _)| *p).filter(|p| p.starts_with(path)).map(SharedString::from));
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
#[test]
fn leading_flags_are_split_from_names() {
    let flag = |code| Flag::new(code).unwrap();
    assert_eq!(split_flag("🇸🇬 新加坡 01"), Some((flag("SG"), "新加坡 01")));
    assert_eq!(split_flag("🇽🇰"), Some((flag("XK"), "")));
    for text in ["", "🇸", "🇸 G", "🇿🇿 未知", "🚀 自动选择", "新加坡 🇸🇬", "SG 01"] {
        assert_eq!(split_flag(text), None, "{text}");
    }
}

#[cfg(test)]
#[test]
fn flags_anywhere_in_a_text_leave_a_space_that_ends_at_their_index() {
    let flag = |code| Flag::new(code).unwrap();
    for text in ["", "节点选择 → 香港 01", "🇸", "🇿🇿 未知", "🚀 自动选择"] {
        assert_eq!(space_flags(text), (text.to_owned(), Vec::new()), "{text}");
    }
    let (spaced, flags) = space_flags("自动 → 🇸🇬 新加坡🇯🇵🇭🇰");
    assert_eq!(spaced, "自动 → \u{3000} 新加坡\u{3000}\u{3000}");
    assert_eq!(flags.iter().map(|(_, flag)| *flag).collect::<Vec<_>>(), [flag("SG"), flag("JP"), flag("HK")]);
    assert!(flags.iter().all(|(end, _)| spaced[..*end].ends_with(FLAG_SPACE)));
}
