//! The menu bar icon: status, show window, start/stop, the tun and system proxy switches, quit. The app
//! keeps running here after its window is closed; quitting leaves the core and the system proxy
//! as they are.

use gpui_kit::{App, AppContext, Context, Entity};
use app_state::helper::Connection;
use helper_api::proto::CoreState;
use tokio::sync::mpsc;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::model::Model;

pub struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    show: MenuItem,
    toggle: MenuItem,
    proxy: CheckMenuItem,
    tun: CheckMenuItem,
    quit: MenuItem,
    shown_running: Option<bool>,
}

pub fn install(model: Entity<Model>, cx: &mut App) -> Entity<Tray> {
    let status = MenuItem::new("gpui-box", false, None);
    let show = MenuItem::new("显示窗口", true, None);
    let toggle = MenuItem::new("启动", true, None);
    let proxy = CheckMenuItem::new("系统代理", true, false, None);
    let tun = CheckMenuItem::new("虚拟网卡", true, false, None);
    let quit = MenuItem::new("退出 gpui-box", true, None);
    let menu = Menu::new();
    menu.append_items(&[
        &status,
        &PredefinedMenuItem::separator(),
        &show,
        &toggle,
        &proxy,
        &tun,
        &PredefinedMenuItem::separator(),
        &quit,
    ])
    .expect("tray menu");
    let icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon_templated(icon(false))
        .with_tooltip("gpui-box")
        .build()
        .expect("tray icon");

    // Menu events arrive on the main thread's event loop; hand them to a GPUI task.
    let (tx, mut rx) = mpsc::unbounded_channel();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = tx.send(event.id);
    }));

    let tray = cx.new(|cx: &mut Context<Tray>| {
        cx.observe(&model, |tray: &mut Tray, model, cx| tray.update(&model.read(cx).clone_view())).detach();
        Tray { icon, status, show, toggle, proxy, tun, quit, shown_running: None }
    });
    tray.update(cx, |tray, cx| tray.update(&model.read(cx).clone_view()));

    let (weak_tray, weak_model) = (tray.downgrade(), model.downgrade());
    cx.spawn(async move |cx| {
        while let Some(id) = rx.recv().await {
            let (Some(tray), Some(model)) = (weak_tray.upgrade(), weak_model.upgrade()) else { return };
            cx.update(|cx| {
                let tray = tray.read(cx);
                if id == *tray.show.id() {
                    crate::show_window(model.clone(), cx);
                } else if id == *tray.toggle.id() {
                    model.update(cx, |m, cx| if m.running() { m.stop(cx) } else { m.start(cx) });
                } else if id == *tray.proxy.id() {
                    model.update(cx, |m, cx| {
                        let on = !m.system_proxy_on();
                        m.set_system_proxy(on, cx)
                    });
                } else if id == *tray.tun.id() {
                    model.update(cx, |m, cx| {
                        let on = !m.tun_on();
                        m.set_tun(on, cx)
                    });
                } else if id == *tray.quit.id() {
                    cx.quit();
                }
            });
        }
    })
    .detach();
    tray
}

/// What the tray shows, copied out of the model.
pub struct TrayView {
    status: String,
    running: bool,
    can_toggle: bool,
    system_proxy: bool,
    tun: bool,
    can_set_tun: bool,
}

impl Model {
    fn clone_view(&self) -> TrayView {
        let status = match &self.connection {
            Connection::Connected { status, .. } => match status.state() {
                CoreState::Started => format!("运行中 · {}", self.selected_profile().map_or("", |p| p.name.as_str())),
                CoreState::Stopped => "已停止".into(),
                CoreState::Fatal => crate::view::fatal_text(status).into(),
                _ => "处理中…".into(),
            },
            _ => "Helper 未连接".to_owned(),
        };
        TrayView {
            status,
            running: self.running(),
            can_toggle: self.connected() && !self.busy && (self.running() || self.settings.selected.is_some()),
            system_proxy: self.system_proxy_on(),
            tun: self.tun_on(),
            // Like the header pill: a switch of the running core.
            can_set_tun: self.running() && !self.busy,
        }
    }
}

impl Tray {
    fn update(&mut self, view: &TrayView) {
        self.status.set_text(&view.status);
        self.toggle.set_text(if view.running { "停止" } else { "启动" });
        self.toggle.set_enabled(view.can_toggle);
        self.proxy.set_checked(view.system_proxy);
        self.tun.set_checked(view.tun);
        self.tun.set_enabled(view.can_set_tun);
        if self.shown_running != Some(view.running) {
            self.shown_running = Some(view.running);
            let _ = self.icon.set_icon_templated(Some(icon(view.running)));
        }
    }
}

/// A template image (black + alpha, recolored by macOS): a ring, filled while the core runs.
fn icon(running: bool) -> Icon {
    const SIZE: u32 = 36;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let c = (SIZE as f32 - 1.0) / 2.0;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let ring = (d - 14.0).abs() < 2.2;
            let dot = running && d < 8.0;
            let alpha = if ring || dot { 255 } else { 0 };
            rgba.extend_from_slice(&[0, 0, 0, alpha]);
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).expect("tray icon image")
}
