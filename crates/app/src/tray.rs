//! The menu bar icon: status, show window, the system proxy and tun switches, quit. The app keeps
//! running here after its window is closed; quitting leaves the core and the system proxy as they
//! are.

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
    proxy: CheckMenuItem,
    tun: CheckMenuItem,
    quit: MenuItem,
    shown_running: Option<bool>,
}

pub fn install(model: Entity<Model>, cx: &mut App) -> Entity<Tray> {
    let status = MenuItem::new("gpui-box", false, None);
    let show = MenuItem::new("显示窗口", true, None);
    let proxy = CheckMenuItem::new("系统代理", true, false, None);
    let tun = CheckMenuItem::new("虚拟网卡", true, false, None);
    let quit = MenuItem::new("退出 gpui-box", true, None);
    let menu = Menu::new();
    menu.append_items(&[
        &status,
        &PredefinedMenuItem::separator(),
        &show,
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
        Tray { icon, status, show, proxy, tun, quit, shown_running: None }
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
    system_proxy: bool,
    tun: bool,
    /// Like the header pills.
    can_switch: bool,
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
            system_proxy: self.system_proxy_on(),
            tun: self.tun_on(),
            can_switch: self.connected() && !self.busy,
        }
    }
}

impl Tray {
    fn update(&mut self, view: &TrayView) {
        self.status.set_text(&view.status);
        self.proxy.set_checked(view.system_proxy);
        self.proxy.set_enabled(view.can_switch);
        self.tun.set_checked(view.tun);
        self.tun.set_enabled(view.can_switch);
        if self.shown_running != Some(view.running) {
            self.shown_running = Some(view.running);
            let _ = self.icon.set_icon_templated(Some(icon(view.running)));
        }
    }
}

/// A template image (black + alpha, recolored by macOS): the menu bar logo, at 35% opacity unless
/// the core runs.
fn icon(running: bool) -> Icon {
    Icon::from_rgba(icon_rgba(running), ICON_SIZE, ICON_SIZE).expect("tray icon image")
}

/// 36 px, shown at 18 pt. The logo is 13 pt, 2.5 pt in from each edge: its square outline fills
/// its bounds, so it is drawn smaller than the round and irregular menu bar icons beside it.
const ICON_SIZE: u32 = 36;
const ICON_INSET: u32 = 5;

fn icon_rgba(running: bool) -> Vec<u8> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(crate::assets::MENU_BAR_LOGO, &usvg::Options::default()).expect("menu bar logo");
    let mut pixmap = tiny_skia::Pixmap::new(ICON_SIZE, ICON_SIZE).expect("tray icon pixmap");
    let (inset, side) = (ICON_INSET as f32, (ICON_SIZE - 2 * ICON_INSET) as f32);
    let scale = side / tree.size().width();
    resvg::render(&tree, tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, inset, inset), &mut pixmap.as_mut());
    let opacity = if running { 1.0 } else { 0.35 };
    pixmap.data().as_chunks::<4>().0.iter().flat_map(|p| [0, 0, 0, (p[3] as f32 * opacity).round() as u8]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(rgba: &[u8], x: u32, y: u32) -> u8 {
        rgba[((y * ICON_SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    fn icon_is_the_logo_inset_on_every_side() {
        let rgba = icon_rgba(true);
        assert_eq!(rgba.len(), (ICON_SIZE * ICON_SIZE * 4) as usize);
        assert!(rgba.as_chunks::<4>().0.iter().all(|p| p[..3] == [0, 0, 0]));
        let max = |pred: &dyn Fn(u32, u32) -> bool| {
            (0..ICON_SIZE).flat_map(|y| (0..ICON_SIZE).map(move |x| (x, y))).filter(|&(x, y)| pred(x, y)).map(|(x, y)| alpha(&rgba, x, y)).max().unwrap()
        };
        assert_eq!(max(&|x, y| x < ICON_INSET || y < ICON_INSET || x >= ICON_SIZE - ICON_INSET || y >= ICON_SIZE - ICON_INSET), 0);
        assert_eq!(max(&|_, _| true), 255);
    }

    #[test]
    fn stopped_icon_is_the_same_shape_at_35_percent() {
        let (on, off) = (icon_rgba(true), icon_rgba(false));
        for (a, b) in on.as_chunks::<4>().0.iter().zip(off.as_chunks::<4>().0) {
            assert_eq!(b[3], (a[3] as f32 * 0.35).round() as u8);
        }
    }
}
