use std::path::PathBuf;
use std::sync::Once;
use std::time::Duration;

use app_state::columns::{Columns, Table};
use app_state::core::{Core, Modes, Snapshot};
use app_state::helper::{Connection, Helper};
use app_state::profiles::{Checked, ProfileId, Profiles, Settings, Source};
use gpui_kit::component::WindowExt;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, App, AppContext, Bounds, Context, Entity, FocusHandle, InteractiveElement, IntoElement, Pixels, Point, Render, Styled, TestAppContext, Window, WindowBounds, WindowOptions, div, point, px, size};
use helper_api::proto::{ApiEndpoint, CoreState, Status};

use super::sidebar::NAV;
use super::{MainView, Page};
use crate::model::Model;

const SIDEBAR_KEY: &str = if cfg!(windows) { "ctrl-b" } else { "ctrl-cmd-s" };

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

#[gpui_kit::test]
async fn the_sidebar_folds_from_its_button_and_the_shortcut(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    let width = |cx: &mut TestAppContext| ui.act(cx, |window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        super::content_width(window, cx)
    });
    let open = width(cx);
    ui.act(cx, |window, cx| window.click("sidebar-fold", cx));
    assert!(ui.fixture.stored().sidebar_collapsed);
    let folded = width(cx);
    assert!(folded > open + px(100.), "{open} {folded}");
    ui.press(SIDEBAR_KEY, cx);
    assert!(!ui.fixture.stored().sidebar_collapsed);
    assert_eq!(width(cx), open);
}

fn run_core(ui: &Ui, modes: Option<Modes>, cx: &mut TestAppContext) {
    let api = ApiEndpoint { port: 1, ..Default::default() };
    let status = Status { state: CoreState::Running.into(), api: Some(api), overrides: Some(Default::default()), ..Default::default() };
    ui.fixture.model.update(cx, |model, cx| {
        model.connection = Connection::Connected { status: Box::new(status) };
        model.runtime = Snapshot { sampled: true, modes, ..Default::default() };
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn the_default_window_just_holds_the_running_overview(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    let overflow = |height: f32, cx: &mut TestAppContext| {
        cx.simulate_window_resize(ui.window, size(super::window_size().width, super::window_size().height + px(height)));
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        });
        ui.view.read_with(cx, |view, _| view.page_scroll[Page::Overview as usize].max_offset().y)
    };
    for count in [0, 3, 12] {
        let list: Vec<String> = (0..count).map(|i| format!("mode {i}")).collect();
        let modes = list.first().cloned().map(|current| Modes { list, current });
        run_core(&ui, modes, cx);
        assert_eq!(overflow(0., cx), px(0.), "{count} modes");
        assert_eq!(overflow(-40., cx), px(40.), "{count} modes");
        assert_eq!(overflow(300., cx), px(0.), "{count} modes");
    }
}

fn divider(ui: &Ui, table: &'static str, at: usize, cx: &mut TestAppContext) -> Point<Pixels> {
    ui.act(cx, |window, cx| {
        window.render_frame(cx);
        window.within(table).find(("column-divider", at)).bounds().center()
    })
}

fn drag_divider(ui: &Ui, table: &'static str, at: usize, by: f32, cx: &mut TestAppContext) -> (Pixels, Pixels) {
    let from = divider(ui, table, at, cx);
    ui.act(cx, |window, cx| window.drag(from, from + point(px(by), px(60.)), cx));
    (from.x, divider(ui, table, at, cx).x)
}

#[gpui_kit::test]
async fn columns_follow_the_pointer_and_are_saved_on_release(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    run_core(&ui, None, cx);
    let near = |a: Pixels, b: Pixels| (a - b).abs() < px(1.5);
    let tables = [
        (Page::Overview, "top-columns", vec![(0, -30.), (1, -30.)], Table::Ranking),
        (Page::Overview, "activity-columns", vec![(0, -30.), (1, -30.)], Table::Activity),
        (Page::Connections, "connection-columns", vec![(0, -40.), (1, -20.), (2, -10.), (3, -8.), (4, -6.)], Table::Connections),
        (Page::Dns, "dns-columns", vec![(0, -40.), (1, -30.), (2, -20.), (3, -20.), (4, -10.)], Table::Dns),
    ];
    let mut before = ui.fixture.stored().columns;
    for (page, table, moves, _) in &tables {
        ui.show(*page, cx);
        for (at, by) in moves {
            let neighbour = if *at == 0 { 1 } else { at - 1 };
            let next = divider(&ui, table, neighbour, cx).x;
            let (from, to) = drag_divider(&ui, table, *at, *by, cx);
            assert!(near(to, from + px(*by)), "{table} {at}: {from} {to}");
            assert!(near(divider(&ui, table, neighbour, cx).x, next), "{table} {at}");
        }
        let (_, left) = drag_divider(&ui, table, 0, -2000., cx);
        let (_, right) = drag_divider(&ui, table, 0, 2000., cx);
        assert!(left < right && right < divider(&ui, table, 1, cx).x, "{table}");
        let after = ui.fixture.stored().columns;
        assert_ne!(after, before, "{table}");
        before = after;
    }
    for (page, table, _, kind) in &tables {
        ui.show(*page, cx);
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.within(*table).double_click(("column-divider", 0usize), cx);
        });
        before.reset(*kind);
        assert_eq!(ui.fixture.stored().columns, before, "{table}");
    }
    assert_eq!(before, Columns::default());
}

struct Other(FocusHandle);

impl Render for Other {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().track_focus(&self.0).size_full()
    }
}

#[gpui_kit::test]
async fn the_sidebar_shortcut_ignores_other_windows(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    let opening = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            cx.new(|_| Other(focus))
        })
    });
    let (other, _) = opening.await.unwrap();
    cx.update_window(other, |_, window, cx| {
        window.activate_window();
        window.render_frame(cx);
        window.press(SIDEBAR_KEY, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!ui.fixture.stored().sidebar_collapsed);
}

#[cfg(windows)]
#[gpui_kit::test]
async fn a_narrow_window_floats_the_sidebar_until_it_widens_or_escape(cx: &mut TestAppContext) {
    let ui = Ui::open(cx).await;
    let resize = |width: f32, cx: &mut TestAppContext| {
        cx.simulate_window_resize(ui.window, size(px(width), px(700.)));
        ui.act(cx, |window, cx| window.render_frame(cx));
    };
    let floating = |cx: &mut TestAppContext| {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.try_find("sidebar-floating").is_some()
        })
    };
    resize(920., cx);
    assert!(!floating(cx));
    ui.press(SIDEBAR_KEY, cx);
    assert!(floating(cx));
    ui.press("down", cx);
    ui.view.read_with(cx, |view, _| assert!(view.page == Page::Connections));
    ui.press("escape", cx);
    assert!(!floating(cx));
    ui.press(SIDEBAR_KEY, cx);
    assert!(floating(cx));
    resize(1320., cx);
    resize(920., cx);
    assert!(!floating(cx));
    assert!(!ui.fixture.stored().sidebar_collapsed);
}
