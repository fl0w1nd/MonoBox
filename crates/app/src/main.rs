//! gpui-box GUI. Runs as the user; everything privileged goes through GPUI-Box Helper (helperd).

mod assets;
mod model;
mod tray;
mod view;

use std::path::PathBuf;

use app_state::core::Core;
use app_state::helper::Helper;
use app_state::profiles::Profiles;
use app_state::remote::Downloader;
use gpui_kit::{
    App, AppContext, Bounds, Entity, Global, KeyBinding, Menu, MenuItem, QuitMode, SystemMenuType, TitlebarOptions,
    WindowBounds, WindowOptions, point, px, size,
};

use crate::model::Model;
use crate::view::MainView;

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).expect("HOME")
}

/// Where the panic hook leaves the panic for the next run's event list.
fn panic_file() -> PathBuf {
    home().join("Library/Logs/gpui-box/last-panic.txt")
}

fn init_logging() {
    let dir = home().join("Library/Logs/gpui-box");
    let appender = std::fs::create_dir_all(&dir).ok().and_then(|()| {
        tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("app")
            .filename_suffix("log")
            .max_log_files(7)
            .build(&dir)
            .ok()
    });
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false);
    match appender {
        Some(appender) => builder.with_writer(appender).init(),
        None => builder.init(),
    }
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(%info, %backtrace, "panic");
        eprintln!("{info}\n{backtrace}");
        let _ = std::fs::write(panic_file(), format!("{}\n{info}\n", app_state::format::now_ms()));
    }));
}

gpui_kit::actions!(gpui_box, [Hide, HideOthers, ShowAll, CloseWindow, Quit]);

/// The app menu and its shortcuts; GPUI starts with an empty one (no Quit, no Cmd-W).
fn install_menus(cx: &mut App) {
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &CloseWindow, cx| {
        // There is only the one window; it is not "active" while the app is in the background.
        // Deferred: an action from the menu or a key is dispatched inside that window's update.
        if let Some(window) = cx.active_window().or_else(|| cx.windows().first().copied()) {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            });
        }
    });
    cx.on_action(|_: &Quit, cx| match cx.try_global::<AppModel>().map(|m| m.0.clone()) {
        Some(model) => model.update(cx, |m, cx| m.quit(cx)),
        None => cx.quit(),
    });
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    cx.set_menus([
        Menu::new("gpui-box").items([
            MenuItem::os_submenu("服务", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("隐藏 gpui-box", Hide),
            MenuItem::action("隐藏其他", HideOthers),
            MenuItem::action("全部显示", ShowAll),
            MenuItem::separator(),
            MenuItem::action("退出 gpui-box", Quit),
        ]),
        Menu::new("窗口").items([MenuItem::action("关闭窗口", CloseWindow)]),
    ]);
}

/// App-lifetime entities: the model (for reopening the window) and the tray icon.
struct AppModel(Entity<Model>, #[allow(dead_code)] Entity<tray::Tray>);

impl Global for AppModel {}

/// Brings the window back, or opens it again after it was closed.
pub fn show_window(model: Entity<Model>, cx: &mut App) {
    if let Some(window) = cx.windows().first() {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    } else {
        let bounds = Bounds::centered(None, size(px(1080.), px(720.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(920.), px(640.))),
            // The sidebar runs up under the traffic lights; macOS still drags the window by the top.
            titlebar: Some(TitlebarOptions {
                title: Some("gpui-box".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(16.), px(18.))),
            }),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| MainView::new(model, window, cx))).expect("open window");
    }
    cx.activate(true);
}

fn main() {
    let last_panic = std::fs::read_to_string(panic_file()).ok();
    let _ = std::fs::remove_file(panic_file());
    init_logging();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "gpui-box starting");
    // tonic needs tokio; GPUI awaits its results through channels and join handles.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio");
    let data_dir = std::env::var_os("GPUI_BOX_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("Library/Application Support/gpui-box"));
    let profiles = Profiles::open(&data_dir).expect("profile directory");
    let socket = std::env::var_os("GPUI_BOX_SOCKET").map(PathBuf::from).unwrap_or_else(|| helper_api::SOCKET_PATH.into());
    let helper = Helper::spawn(runtime.handle(), socket);
    let core = Core::spawn(runtime.handle(), helper.connection());
    let downloader = Downloader::new(runtime.handle());

    let app = gpui_kit::application().with_assets(assets::AppAssets);
    // Dock icon clicked while the window is closed.
    app.on_reopen(|cx| {
        if let Some(model) = cx.try_global::<AppModel>().map(|m| m.0.clone()) {
            show_window(model, cx);
        }
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        // Closing the window leaves the app in the menu bar; Quit is explicit.
        cx.set_quit_mode(QuitMode::Explicit);
        install_menus(cx);
        view::init(cx);
        let model = cx.new(|cx| Model::new(helper, core, profiles, downloader, last_panic.as_deref(), cx));
        let tray = tray::install(model.clone(), cx);
        cx.set_global(AppModel(model.clone(), tray));
        show_window(model, cx);
    });
    drop(runtime);
}
