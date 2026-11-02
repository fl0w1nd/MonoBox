//! The tray icon: status, show window, the system proxy and tun switches, quit. The app keeps
//! running here after its window is closed; quitting follows the saved action or the user's choice.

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
    shown: Option<TrayView>,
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
    let builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("gpui-box");
    #[cfg(windows)]
    let builder = builder.with_menu_on_left_click(false);
    #[cfg(target_os = "macos")]
    let builder = builder.with_icon_templated(icon(false));
    #[cfg(not(target_os = "macos"))]
    let builder = builder.with_icon(icon(false));
    let icon = builder.build().expect("tray icon");

    // Menu events arrive on the main thread's event loop; hand them to a GPUI task.
    let (tx, mut rx) = mpsc::unbounded_channel();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = tx.send(event.id);
    }));

    let tray = cx.new(|cx: &mut Context<Tray>| {
        cx.observe(&model, |tray: &mut Tray, model, cx| tray.update(&model.read(cx).clone_view())).detach();
        Tray { icon, status, show, proxy, tun, quit, shown: None }
    });
    tray.update(cx, |tray, cx| tray.update(&model.read(cx).clone_view()));

    #[cfg(windows)]
    {
        use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
        let (tx, mut rx) = mpsc::unbounded_channel();
        let icon_id = tray.read(cx).icon.id().clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if matches!(event, TrayIconEvent::Click { id, button: MouseButton::Left, button_state: MouseButtonState::Up, .. } if id == icon_id) {
                let _ = tx.send(());
            }
        }));
        let model = model.downgrade();
        cx.spawn(async move |cx| {
            while rx.recv().await.is_some() {
                let Some(model) = model.upgrade() else { break };
                cx.update(|cx| crate::show_window(model, cx));
            }
        }).detach();
    }

    let (weak_tray, weak_model) = (tray.downgrade(), model.downgrade());
    cx.spawn(async move |cx| {
        while let Some(id) = rx.recv().await {
            let (Some(tray), Some(model)) = (weak_tray.upgrade(), weak_model.upgrade()) else { return };
            cx.update(|cx| {
                let menu = tray.read(cx);
                if id == *menu.show.id() {
                    crate::show_window(model.clone(), cx);
                } else if id == *menu.proxy.id() {
                    // Native check items toggle before their menu event is delivered.
                    tray.update(cx, |tray, _| {
                        if let Some(shown) = &mut tray.shown { shown.system_proxy = !shown.system_proxy; }
                    });
                    model.update(cx, |m, cx| {
                        let on = !m.system_proxy_on();
                        m.set_system_proxy(on, cx)
                    });
                } else if id == *menu.tun.id() {
                    tray.update(cx, |tray, _| {
                        if let Some(shown) = &mut tray.shown { shown.tun = !shown.tun; }
                    });
                    model.update(cx, |m, cx| {
                        let on = !m.tun_on();
                        m.set_tun(on, cx)
                    });
                } else if id == *menu.quit.id() {
                    crate::request_quit(model.clone(), cx);
                }
            });
        }
    })
    .detach();
    tray
}

/// What the tray shows, copied out of the model.
#[derive(Clone, PartialEq, Eq)]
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
        let before = self.shown.as_ref();
        if before.is_none_or(|b| b.status != view.status) { self.status.set_text(&view.status); }
        if before.is_none_or(|b| b.system_proxy != view.system_proxy) { self.proxy.set_checked(view.system_proxy); }
        if before.is_none_or(|b| b.tun != view.tun) { self.tun.set_checked(view.tun); }
        if before.is_none_or(|b| b.can_switch != view.can_switch) {
            self.proxy.set_enabled(view.can_switch);
            self.tun.set_enabled(view.can_switch);
        }
        if before.is_none_or(|b| b.running != view.running) {
            #[cfg(target_os = "macos")]
            let _ = self.icon.set_icon_templated(Some(icon(view.running)));
            #[cfg(not(target_os = "macos"))]
            let _ = self.icon.set_icon(Some(icon(view.running)));
        }
        self.shown = Some(view.clone());
    }
}

/// The logo, at 35% opacity unless the core runs. On macOS a template image (black + alpha,
/// recolored by the system) of the menu bar logo; elsewhere the app icon in color.
fn icon(running: bool) -> Icon {
    Icon::from_rgba(icon_rgba(running), ICON_SIZE, ICON_SIZE).expect("tray icon image")
}

/// 36 px, shown at 18 pt. The logo is 13 pt, 2.5 pt in from each edge: its square outline fills
/// its bounds, so it is drawn smaller than the round and irregular menu bar icons beside it.
#[cfg(target_os = "macos")]
const ICON_SIZE: u32 = 36;
#[cfg(target_os = "macos")]
const ICON_INSET: u32 = 5;
#[cfg(target_os = "macos")]
const ICON_SVG: &[u8] = crate::assets::MENU_BAR_LOGO;

/// 32 px, the notification area's size at 200%; the app icon is a full tile.
#[cfg(not(target_os = "macos"))]
const ICON_SIZE: u32 = 32;
#[cfg(not(target_os = "macos"))]
const ICON_INSET: u32 = 0;
#[cfg(not(target_os = "macos"))]
const ICON_SVG: &[u8] = crate::assets::LOGO_SVG;

/// Straight (not premultiplied) RGBA.
fn icon_rgba(running: bool) -> Vec<u8> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_data(ICON_SVG, &usvg::Options::default()).expect("tray logo");
    let mut pixmap = tiny_skia::Pixmap::new(ICON_SIZE, ICON_SIZE).expect("tray icon pixmap");
    let (inset, side) = (ICON_INSET as f32, (ICON_SIZE - 2 * ICON_INSET) as f32);
    let scale = side / tree.size().width();
    resvg::render(&tree, tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, inset, inset), &mut pixmap.as_mut());
    let opacity = if running { 1.0 } else { 0.35 };
    let template = cfg!(target_os = "macos");
    pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            let a = (c.alpha() as f32 * opacity).round() as u8;
            if template { [0, 0, 0, a] } else { [c.red(), c.green(), c.blue(), a] }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    fn alpha(rgba: &[u8], x: u32, y: u32) -> u8 {
        rgba[((y * ICON_SIZE + x) * 4 + 3) as usize]
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn icon_is_a_template_of_the_logo_inset_on_every_side() {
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
