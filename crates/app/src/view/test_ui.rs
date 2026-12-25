use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use app_state::core::{Core, Snapshot};
use app_state::helper::{Connection, Helper};
use app_state::profiles::{Checked, ProfileId, Profiles, Settings, Source};
use gpui_kit::component::WindowExt;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, App, AppContext, Bounds, Entity, Point, TestAppContext, Window, WindowBounds, WindowOptions, px, size};
use helper_api::proto::{CoreState, Status};

use super::{MainView, NAV, Page};
use crate::model::Model;

fn isolate() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: std, Apple's libc and Win32 serialize environment access, and these variables are never written again.
        unsafe {
            std::env::set_var("MONOBOX_SANDBOX", "1");
            std::env::set_var("NO_PROXY", "127.0.0.1");
            std::env::set_var("MONOBOX_DATA_DIR", std::env::temp_dir().join("monobox-ui-tests"));
        }
    });
}

pub struct Fixture {
    pub model: Entity<Model>,
    pub profile: ProfileId,
    data: tempfile::TempDir,
    // GPUI's test scheduler rejects wakeups from other threads, so only `poll` runs this runtime.
    runtime: tokio::runtime::Runtime,
}

impl Fixture {
    pub fn new(cx: &mut TestAppContext) -> Self {
        Self::on(None, cx)
    }

    pub fn on(endpoint: Option<PathBuf>, cx: &mut TestAppContext) -> Self {
        isolate();
        // The model reads files on threads of its own, and GPUI's test scheduler rejects their wakeups unless parking is allowed.
        cx.executor().allow_parking();
        let data = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut profiles = Profiles::open(data.path()).unwrap();
        let profile = profiles.create("配置", Source::Local, &Checked::new(r#"{"outbounds":[]}"#.into()).unwrap()).unwrap();
        let helper = Helper::spawn(runtime.handle(), endpoint.unwrap_or_else(|| data.path().join("absent")), None);
        let core = Core::spawn(runtime.handle(), helper.connection());
        let model = cx.update(|cx| {
            gpui_kit::init(cx);
            super::init(cx);
            cx.set_reduce_motion(true);
            cx.new(|cx| Model::new(helper, core, profiles, runtime.handle(), None, cx))
        });
        Self { model, profile, data, runtime }
    }

    pub fn poll(&self, cx: &mut TestAppContext) {
        self.runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        cx.run_until_parked();
    }

    pub fn library(&self) -> Profiles {
        Profiles::open(self.data.path()).unwrap()
    }

    pub fn stored(&self) -> Settings {
        self.library().settings().unwrap()
    }
}

pub struct Ui {
    pub window: AnyWindowHandle,
    pub view: Entity<MainView>,
    pub fixture: Fixture,
}

impl Ui {
    pub async fn open(cx: &mut TestAppContext) -> Self {
        let fixture = Fixture::new(cx);
        let model = fixture.model.clone();
        let bounds = Bounds { origin: Point::default(), size: size(px(1240.), px(800.)) };
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        let opening = cx.update(|cx| gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| MainView::new(model, window, cx))));
        let (window, view) = opening.await.unwrap();
        let ui = Self { window, view, fixture };
        ui.act(cx, |window, _| window.activate_window());
        ui
    }

    pub fn act<R>(&self, cx: &mut TestAppContext, action: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        let result = cx.update_window(self.window, |_, window, cx| action(window, cx)).unwrap();
        cx.run_until_parked();
        result
    }

    pub fn show(&self, page: Page, cx: &mut TestAppContext) {
        self.act(cx, |window, cx| self.view.update(cx, |view, cx| view.show_page(page, window, cx)));
    }

    pub fn press(&self, key: &str, cx: &mut TestAppContext) {
        self.act(cx, |window, cx| window.press(key, cx));
    }

    pub fn input(&self, text: &str, cx: &mut TestAppContext) {
        self.act(cx, |window, cx| window.input(text, cx));
    }

    pub fn has_dialog(&self, cx: &mut TestAppContext) -> bool {
        cx.executor().advance_clock(Duration::from_secs(1));
        self.act(cx, |window, cx| window.has_active_dialog(cx))
    }

    pub fn run_core(&self, runtime: Snapshot, cx: &mut TestAppContext) {
        let status = Box::new(Status { state: CoreState::Running.into(), ..Default::default() });
        self.fixture.model.update(cx, |model, cx| {
            model.connection = Connection::Connected { status };
            model.runtime = runtime;
            cx.notify();
        });
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
async fn sidebar_opens_every_page(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    for page in NAV.iter().flat_map(|(_, pages)| pages.iter().copied()) {
        let selected = ui.act(cx, |window, cx| {
            window.render_frame(cx);
            let mut sidebar = window.within("sidebar-nav");
            sidebar.click(page.title(), cx);
            sidebar.find(page.title()).selected()
        });
        assert_eq!(selected, Some(true), "{}", page.title());
        assert!(ui.view.read_with(cx, |view, _| view.page == page), "{}", page.title());
    }
}

#[gpui_kit::test]
async fn connecting_does_not_offer_reinstallation(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    for (connection, offered) in [(Connection::Connecting, false), (Connection::Mismatch, true)] {
        ui.fixture.model.update(cx, |model, cx| {
            model.connection = connection;
            cx.notify();
        });
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            assert_eq!(window.try_find("install-helper").is_some(), offered);
        });
    }
}
