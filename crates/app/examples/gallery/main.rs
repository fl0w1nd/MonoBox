#[path = "../../src/assets.rs"]
#[allow(dead_code)]
mod assets;
mod backend;
mod cards;
mod fixtures;
#[path = "../../src/model/mod.rs"]
#[allow(dead_code)]
mod model;
mod system;
#[path = "../../src/view/mod.rs"]
#[allow(dead_code)]
mod view;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use app_state::core::Core;
use app_state::helper::Helper;
use app_state::profiles::{DEFAULT_ID, Appearance, Checked, Profiles, Remote, Settings, Source};
use app_state::service_status::Service;
use app_state::subscription::SubscriptionInfo;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, App, AppContext, Bounds, Entity, HeadlessAppContext, Point, Pixels, Role, Size, Window, WindowBounds, WindowOptions, px};
use tokio::runtime::Runtime;

use backend::{CoreState, HelperState};
use model::Model;
use view::MainView;

const COMPACT: Size<Pixels> = Size { width: px(920.), height: px(640.) };
const OVERLAYS: [(&str, &[&str]); 3] = [("DNS", &["dns-advanced", "dns-range-trigger", "dns-more", "dns-row-59", "dns-row-56"]), ("概览", &["events-entry", "open-profile-drawer", "service-card-open"]), ("工具", &["open-network-diagnostics", "open-dns-lookup", "open-ping", "open-network-quality", "open-stun"])];

pub struct Profile {
    name: &'static str,
    url: Option<&'static str>,
    subscription: Option<SubscriptionInfo>,
    content: String,
}

pub struct World {
    helper: HelperState,
    core: CoreState,
    profiles: Vec<Profile>,
    settings: fn(&mut Settings),
}

pub(crate) const DIAGNOSTICS: app_state::diagnostics::Source = fixtures::DIAGNOSTICS;

pub(crate) fn main_window(cx: &App) -> Option<AnyWindowHandle> {
    cx.windows().first().copied()
}

pub(crate) fn quit_app(_: &mut App) {}

pub(crate) fn restart_app(_: &mut App) {}

pub(crate) fn show_window(_: Entity<Model>, _: &mut App) {}

struct Stage {
    model: Entity<Model>,
    window: AnyWindowHandle,
    cx: HeadlessAppContext,
    runtime: Runtime,
    _data: tempfile::TempDir,
}

impl Stage {
    fn open(world: World, size: Size<Pixels>, appearance: Appearance) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio");
        let data = tempfile::tempdir().expect("data directory");
        let mut profiles = Profiles::open(data.path()).expect("profiles");
        let mut selected = None;
        for profile in world.profiles {
            let source = profile.url.map_or(Source::Local, |url| Source::Remote(Remote { subscription: profile.subscription, ..Remote::new(url, false, 0, system::NOW) }));
            let id = profiles.create(profile.name, source, &Checked::new(profile.content).expect("content")).expect("profile");
            let file = std::fs::File::options().append(true).open(profiles.content_path(id)).expect("profile file");
            file.set_modified(std::time::SystemTime::now()).expect("profile time");
            selected = selected.or(Some(id));
        }
        let mut settings = Settings { selected_profile_id: selected, appearance, ..Settings::default() };
        settings.overrides.api.secret = "gallery-secret".into();
        (world.settings)(&mut settings);
        profiles.save_settings(&settings).expect("settings");
        let mut state = world.helper;
        state.status.profile_id = selected.unwrap_or(DEFAULT_ID).to_string();

        let socket = data.path().join("helper.sock");
        runtime.block_on(backend::serve(&socket, state, world.core));
        let helper = Helper::spawn(runtime.handle(), socket, None);
        let core = Core::spawn(runtime.handle(), helper.connection());

        let text = gpui_kit::platform::current_platform(true).text_system();
        let mut cx = HeadlessAppContext::with_platform(text, Arc::new(assets::AppAssets), gpui_kit::platform::current_headless_renderer);
        // The scheduler accepts wakeups from Tokio's blocking pool only after parking has been allowed once.
        cx.allow_parking();
        cx.forbid_parking();
        let model = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::component::set_locale("zh-CN");
            view::init(cx);
            cx.set_reduce_motion(true);
            cx.new(|cx| Model::new(helper, core, profiles, runtime.handle(), None, cx))
        });
        let bounds = Bounds { origin: Point::default(), size };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let shown = model.clone();
        cx.update(|cx| gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| MainView::new(shown, window, cx)))).detach();
        cx.run_until_parked();
        let window = cx.update(|cx| main_window(cx)).expect("window");
        let mut stage = Self { model, window, cx, runtime, _data: data };
        stage.act(|window, _| window.activate_window());
        stage
    }

    fn act<R>(&mut self, action: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let result = self.cx.update_window(self.window, |_, window, cx| action(window, cx)).expect("window");
        self.settle();
        result
    }

    fn settle(&mut self) {
        loop {
            for _ in 0..5 {
                self.cx.run_until_parked();
                self.runtime.block_on(async { tokio::time::sleep(Duration::from_millis(2)).await });
            }
            self.cx.advance_clock(Duration::from_secs(1));
            self.cx.update_window(self.window, |_, window, cx| window.render_frame(cx)).expect("window");
            if !self.model.read_with(&self.cx, |m, _| Service::ALL.iter().any(|service| m.checking_service(*service))) {
                return;
            }
        }
    }
}

fn shoot_cards(out: &Path, width: &str, size: Size<Pixels>) {
    let mut saving = Vec::new();
    for case in cards::all() {
        let (name, fails) = (case.name, case.fails);
        let mut stage = Stage::open(case.world, size, Appearance::Light);
        if fails {
            let id = stage.model.read_with(&stage.cx, |m, _| m.selected_profile_id());
            let model = stage.model.clone();
            stage.act(|_, cx| model.update(cx, |m, cx| m.update_remote(id, cx)));
            for _ in 0..50 {
                stage.settle();
                if stage.model.read_with(&stage.cx, |m, _| m.updates.error(id).is_some()) {
                    break;
                }
            }
        }
        let image = stage.cx.capture_screenshot(stage.window).expect("Metal frame");
        let path = out.join(format!("card-{width}-{name}.png"));
        saving.push(std::thread::spawn(move || image.save(path).expect("PNG")));
    }
    saving.into_iter().for_each(|image| image.join().expect("PNG"));
}

fn main() {
    let out = std::env::args().nth(1).expect("usage: gallery <directory>");
    let isolated = tempfile::tempdir().expect("data directory");
    // SAFETY: no other thread has started.
    unsafe {
        std::env::set_var("TZ", "Asia/Shanghai");
        std::env::set_var("HOME", isolated.path());
        std::env::set_var("MONOBOX_SANDBOX", "1");
        std::env::set_var("MONOBOX_DATA_DIR", isolated.path());
        for name in ["HTTP_PROXY", "HTTPS_PROXY"] {
            std::env::set_var(name, "http://127.0.0.1:9");
        }
        std::env::remove_var("NO_PROXY");
    }
    std::fs::create_dir_all(&out).expect("output directory");
    match std::env::args().nth(2).as_deref() {
        Some("cards") => return shoot_cards(Path::new(&out), "wide", view::window_size()),
        Some("cards-narrow") => return shoot_cards(Path::new(&out), "narrow", Size { width: COMPACT.width, height: px(1200.) }),
        _ => {}
    }
    let mut saving = Vec::new();
    for (world_name, world) in [("stopped", fixtures::stopped as fn() -> World), ("failed", fixtures::failed), ("running", fixtures::running)] {
        for (variant, size, appearance) in [("", view::window_size(), Appearance::Light), ("-dark", view::window_size(), Appearance::Dark), ("-compact", COMPACT, Appearance::Light)] {
            let mut stage = Stage::open(world(), size, appearance);
            let mut shoot = |stage: &mut Stage, view: &str| {
                let image = stage.cx.capture_screenshot(stage.window).expect("Metal frame");
                let path = Path::new(&out).join(format!("{view}-{world_name}{variant}.png"));
                saving.push(std::thread::spawn(move || image.save(path).expect("PNG")));
            };
            for page in stage.act(|window, _| window.within("sidebar-nav").find_all_by_role(Role::Tab)) {
                let id = page.path().last().expect("page id").clone();
                stage.act(|window, cx| window.click(id, cx));
                let name = page.label().expect("page name");
                shoot(&mut stage, name);
                for overlay in OVERLAYS.iter().filter(|(page, _)| *page == name).flat_map(|(_, overlays)| *overlays).copied() {
                    if stage.act(|window, cx| window.try_find(overlay).is_some_and(|e| e.visible()).then(|| window.click(overlay, cx))).is_some() {
                        shoot(&mut stage, overlay);
                        stage.act(|window, cx| window.press("escape", cx));
                    }
                }
            }
        }
    }
    saving.into_iter().for_each(|image| image.join().expect("PNG"));
}
