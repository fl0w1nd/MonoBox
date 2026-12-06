// A release build on Windows opens no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod model;
#[cfg(target_os = "macos")]
mod terminate;
mod tray;
mod view;

use std::path::PathBuf;

use app_state::core::Core;
use app_state::helper::Helper;
use app_state::profiles::Profiles;
use app_state::remote::Downloader;
#[cfg(windows)]
use app_state::single_instance::Request;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, Global, KeyBinding, QuitMode, TitlebarOptions,
    WindowBounds, WindowOptions, px, size,
};
#[cfg(not(windows))]
use gpui_kit::{Menu, MenuItem, SystemMenuType, point};
#[cfg(target_os = "macos")]
use gpui_kit::{ActivationPolicy, WindowingRequest};

use crate::model::Model;
use crate::view::MainView;

fn panic_file() -> PathBuf {
    app_state::paths::log_dir().join("last-panic.txt")
}

fn init_logging() {
    init_log_writer();
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(%info, %backtrace, "panic");
        eprintln!("{info}\n{backtrace}");
        let _ = std::fs::write(panic_file(), format!("{}\n{info}\n", app_state::format::now_ms()));
    }));
}

fn init_log_writer() {
    let dir = app_state::paths::log_dir();
    let appender = logfile::Daily::new(&dir, "app").ok();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false);
    match appender {
        Some(appender) => builder.with_writer(appender).init(),
        None => builder.init(),
    }
}

#[cfg(windows)]
fn admission_failed(error: &std::io::Error) -> ! {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    init_log_writer();
    tracing::error!(%error, "single instance");
    eprintln!("{error}");
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, caption) = (wide(&format!("MonoBox 未能启动\n\n{error}")), wide("MonoBox"));
    // SAFETY: both strings are NUL-terminated and outlive the call; no owner window.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_OK | MB_ICONERROR) };
    std::process::exit(1);
}

gpui_kit::actions!(monobox, [Hide, HideOthers, ShowAll, CloseWindow, Quit]);

fn install_menus(cx: &mut App) {
    #[cfg(not(windows))]
    install_macos_menus(cx);
    #[cfg(windows)]
    cx.bind_keys([KeyBinding::new("ctrl-w", CloseWindow, None)]);
    cx.on_action(|_: &CloseWindow, cx| {
        // There is only the one window; it is not "active" while the app is in the background.
        // Deferred: an action from the menu or a key is dispatched inside that window's update.
        if let Some(window) = cx.active_window().or_else(|| main_window(cx)) {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            });
        }
    });
}

/// GPUI starts with an empty menu (no Quit, no Cmd-W).
#[cfg(not(windows))]
fn install_macos_menus(cx: &mut App) {
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Quit, cx| match cx.try_global::<AppModel>().map(|m| m.0.clone()) {
        Some(model) => request_quit(model, cx),
        None => quit_app(cx),
    });
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    cx.set_menus([
        Menu::new("MonoBox").items([
            MenuItem::os_submenu("服务", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("隐藏 MonoBox", Hide),
            MenuItem::action("隐藏其他", HideOthers),
            MenuItem::action("全部显示", ShowAll),
            MenuItem::separator(),
            MenuItem::action("退出 MonoBox", Quit),
        ]),
        Menu::new("窗口").items([MenuItem::action("关闭窗口", CloseWindow)]),
    ]);
}

struct AppModel(Entity<Model>, #[allow(dead_code)] Entity<tray::Tray>);

impl Global for AppModel {}

/// The main window, once opened; the tray menu on Windows is a window too.
struct MainWindow(AnyWindowHandle);

impl Global for MainWindow {}

pub(crate) fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    let window = cx.try_global::<MainWindow>()?.0;
    cx.windows().contains(&window).then_some(window)
}

pub(crate) fn quit_app(cx: &mut App) {
    #[cfg(target_os = "macos")]
    terminate::allow();
    cx.quit();
}

pub fn request_quit(model: Entity<Model>, cx: &mut App) {
    if !model.read(cx).quit_asks() {
        model.update(cx, |m, cx| m.quit(cx));
        return;
    }
    show_window(model.clone(), cx);
    cx.defer(move |cx| {
        if let Some(window) = main_window(cx) {
            let _ = window.update(cx, |_, window, cx| view::quit::open(model, window, cx));
        }
    });
}

pub(crate) fn show_update(model: Entity<Model>, cx: &mut App) {
    show_page(model.clone(), view::Page::About, cx);
    cx.defer(move |cx| {
        if let Some(window) = main_window(cx) {
            let _ = window.update(cx, |_, window, cx| view::update_dialog::open(model, false, window, cx));
        }
    });
}

pub(crate) fn show_page(model: Entity<Model>, page: view::Page, cx: &mut App) {
    show_window(model, cx);
    if let Some(window) = main_window(cx) {
        let _ = window.update(cx, |_, window, cx| {
            if let Ok(view) = gpui_kit::base::Root::read(window, cx).view().clone().downcast::<MainView>() {
                view.update(cx, |view, cx| view.show_page(page, window, cx));
            }
        });
    }
}

pub fn show_window(model: Entity<Model>, cx: &mut App) {
    // In the Dock and the app switcher only while the main window is open.
    #[cfg(target_os = "macos")]
    cx.set_activation_policy(ActivationPolicy::Regular);
    if let Some(window) = main_window(cx) {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    } else {
        let bounds = Bounds::centered(None, size(px(1152.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(920.), px(640.))),
            // The sidebar runs up under the traffic lights; macOS still drags the window by the top.
            // Windows draws its own caption buttons over the top edge.
            titlebar: Some(TitlebarOptions {
                title: Some("MonoBox".into()),
                appears_transparent: true,
                #[cfg(not(windows))]
                traffic_light_position: Some(point(px(16.), px(18.))),
                #[cfg(windows)]
                traffic_light_position: None,
            }),
            ..Default::default()
        };
        let (window, _) = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| MainView::new(model, window, cx))).expect("open window");
        #[cfg(windows)]
        view::fonts::configure_window(window, cx);
        cx.set_global(MainWindow(window));
    }
    cx.activate(true);
}

fn main() {
    // Explorer's Taildrop verb starts the GUI once per file.
    #[cfg(windows)]
    let taildrop = app_state::taildrop_menu::send_paths(std::env::args_os().skip(1), &std::env::current_dir().unwrap_or_default());
    // Started at login, a second process leaves the running instance as it is.
    #[cfg(windows)]
    let handoff = (!app_state::launch_at_login::launched_at_login()).then_some(&taildrop[..]);
    #[cfg(windows)]
    let Some((_instance, mut requests)) = app_state::single_instance::acquire(handoff).unwrap_or_else(|error| admission_failed(&error)) else { return };
    let last_panic = std::fs::read_to_string(panic_file()).ok();
    let _ = std::fs::remove_file(panic_file());
    init_logging();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "MonoBox starting");
    #[cfg(windows)]
    match app_state::launch_at_login::repair() {
        Ok(true) => tracing::info!("login item pointed at this program"),
        Ok(false) => {}
        Err(error) => tracing::warn!(%error, "repairing the login item"),
    }
    // tonic needs tokio; GPUI awaits its results through channels and join handles.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio");
    let data_dir = app_state::paths::data_dir();
    let profiles = Profiles::open(&data_dir).expect("profile directory");
    let endpoint = std::env::var_os("MONOBOX_HELPER_ENDPOINT").map(PathBuf::from).unwrap_or_else(|| helper_api::ENDPOINT.into());
    let helper = Helper::spawn(runtime.handle(), endpoint, app_state::installer::bundle_check());
    let core = Core::spawn(runtime.handle(), helper.connection());
    let downloader = Downloader::new(runtime.handle());
    let updater = app_state::updater::Updater::new(runtime.handle());

    let app = gpui_kit::application().with_assets(assets::AppAssets);
    // Launches as the accessory `LSUIElement` declares; without this GPUI turns it `Regular` when
    // launching finishes. On macOS a headless request is only that policy.
    #[cfg(target_os = "macos")]
    let app = app.with_windowing(WindowingRequest::Headless);
    // Dock icon clicked while the window is closed.
    app.on_reopen(|cx| {
        if let Some(model) = cx.try_global::<AppModel>().map(|m| m.0.clone()) {
            show_window(model, cx);
        }
    });
    app.run(move |cx| {
        // macOS: read while the launch event is being handled.
        let at_login = app_state::launch_at_login::launched_at_login();
        gpui_kit::init(cx);
        gpui_kit::component::set_locale("zh-CN");
        // Closing the window leaves the application running in the tray.
        cx.set_quit_mode(QuitMode::Explicit);
        install_menus(cx);
        #[cfg(target_os = "macos")]
        terminate::install(cx);
        #[cfg(target_os = "macos")]
        cx.on_window_closed(|cx, _| {
            if main_window(cx).is_none() {
                cx.set_activation_policy(ActivationPolicy::Accessory);
            }
        })
        .detach();
        view::init(cx);
        let model = cx.new(|cx| Model::new(helper, core, profiles, downloader, updater, last_panic.as_deref(), cx));
        let tray = tray::install(model.clone(), cx);
        cx.set_global(AppModel(model.clone(), tray));
        #[cfg(windows)]
        {
            let model = model.downgrade();
            cx.spawn(async move |cx| {
                while let Some(request) = requests.recv().await {
                    let Some(model) = model.upgrade() else { break };
                    cx.update(|cx| match request {
                        Request::Reopen(paths) if paths.is_empty() => show_window(model, cx),
                        Request::Reopen(paths) => view::taildrop_send::request(model, paths, cx),
                        Request::Quit => {
                            tracing::info!("installer requested GUI quit");
                            model.update(cx, |m, cx| m.quit(cx));
                        }
                    });
                }
            }).detach();
        }
        #[cfg(windows)]
        if !taildrop.is_empty() {
            view::taildrop_send::request(model, taildrop, cx);
            return;
        }
        // Launched at login, the application starts in the tray.
        if !at_login {
            show_window(model, cx);
        }
    });
    drop(runtime);
}
