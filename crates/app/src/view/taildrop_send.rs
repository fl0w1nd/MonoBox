//! The dialog for files sent from Explorer's menu: the files, the endpoint when more than one can
//! send, and the device to send them to. Files arriving while it is open join the list.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use app_state::core::SessionId;
use app_state::core::tailscale::{Endpoint, Peer};
use app_state::format;
use app_state::taildrop_menu::VERB;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, Context, Div, Entity, FocusHandle, InteractiveElement, KeyDownEvent, IntoElement, ParentElement, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::MainView;
use super::picker::{self, Picker, PickerItem};
use super::tailscale::{device_icon, heading, note, rows, two_lines};
use super::widgets::RaisedButton as _;
use super::widgets::{
    DIALOG_CHROME, FOCUS_RING_ROOM, RingRoom, TILE_RADIUS, TabFocus, action_button, badge, centered_top, control_press, focus_halo, measure, tab_key, primary_button, sky_color, tabular,
    tint,
};
use crate::assets::AppIcon;
use crate::model::Model;

const WIDTH: f32 = 460.;
const FILE_ROW: f32 = 34.;
const DEVICE_ROW: f32 = 48.;

/// Adds `paths` to the files to send and shows the dialog with them.
pub fn request(model: Entity<Model>, paths: Vec<PathBuf>, cx: &mut App) {
    // Dropped with the dialog, however it closes; held from now so that files arriving before it
    // opens join it.
    let open = Rc::new(());
    let opening = model.update(cx, |m, cx| m.queue_taildrop_files(paths, &open, cx));
    crate::show_window(model.clone(), cx);
    if opening {
        cx.defer(move |cx| {
            if let Some(window) = crate::main_window(cx) {
                let _ = window.update(cx, |_, window, cx| show(model, open, window, cx));
            }
        });
    }
}

fn show(model: Entity<Model>, open: Rc<()>, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| SendDialog::new(model.clone(), cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let _ = &open;
        let ready = view.read(cx).target(model.read(cx)).is_some();
        let top = centered_top(window, view.read(cx).height.get() + DIALOG_CHROME + 52.);
        let send = {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| view.update(cx, |v, cx| v.send(window, cx))
        };
        dialog
            .title(VERB)
            .w(px(WIDTH))
            .margin_top(top)
            .entrance(DialogEntrance::FadeSlide)
            .overlay_closable(false)
            .child(view.clone())
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(action_button("taildrop-send-cancel", cx).label("取消").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(primary_button("taildrop-send-confirm").label("发送").disabled_raised(!ready).on_click(send)),
            )
    });
}

struct SendDialog {
    model: Entity<Model>,
    /// The endpoint picked; `None` for the first that can send.
    endpoint: Option<String>,
    /// The device picked: the core session that listed it, the endpoint's tag and the device's
    /// stable ID.
    peer: Option<(Option<SessionId>, String, String)>,
    height: Rc<Cell<f32>>,
    files_scroll: ScrollHandle,
    devices_scroll: ScrollHandle,
    devices_focus: TabFocus,
}

/// Endpoints that can send files now.
fn senders(m: &Model) -> impl Iterator<Item = &Endpoint> {
    m.tailscale.endpoints.iter().filter(|e| e.running() && e.can_share_files)
}

impl SendDialog {
    fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            model,
            endpoint: None,
            peer: None,
            height: Rc::new(Cell::new(240.)),
            files_scroll: ScrollHandle::new(),
            devices_scroll: ScrollHandle::new(),
            devices_focus: TabFocus::default(),
        }
    }

    fn endpoint<'a>(&self, m: &'a Model) -> Option<&'a Endpoint> {
        let picked = self.endpoint.as_deref().and_then(|tag| senders(m).find(|e| e.tag == tag));
        picked.or_else(|| senders(m).next())
    }

    /// The device picked on endpoint `e` of core session `session`.
    fn picked(&self, session: Option<SessionId>, e: &Endpoint) -> Option<&str> {
        self.peer.as_ref().filter(|(s, tag, _)| *s == session && *tag == e.tag).map(|(.., id)| id.as_str())
    }

    /// The endpoint and the device picked on it, while files wait and the device can take them.
    fn target<'a>(&self, m: &'a Model) -> Option<(&'a Endpoint, &'a Peer)> {
        let e = self.endpoint(m)?;
        let peer = e.peer(self.picked(m.tailscale.session, e)?).filter(|p| e.can_send_to(p))?;
        (!m.taildrop_outbox.is_empty()).then_some((e, peer))
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.peer.as_ref().and_then(|(s, ..)| *s);
        let Some((tag, peer)) = self.target(self.model.read(cx)).map(|(e, p)| (e.tag.clone(), p.clone())) else { return };
        if !self.model.update(cx, |m, cx| m.send_taildrop_outbox(session, &tag, &peer, cx)) {
            return;
        }
        if let Ok(main) = gpui_kit::base::Root::read(window, cx).view().clone().downcast::<MainView>() {
            main.update(cx, |main, cx| main.show_taildrop(tag, window, cx));
        }
        window.close_dialog(cx);
    }

    fn files(&self, m: &Model, theme: &Theme) -> Div {
        let outbox = &m.taildrop_outbox;
        let lines = outbox.files().iter().map(|file| {
            h_flex()
                .h(px(FILE_ROW))
                .px_3()
                .gap_2p5()
                .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::FileArrowUp).size(px(15.))))
                .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).child(file.name.clone()))
                .child(div().flex_shrink_0().text_size(px(12.)).font_features(tabular()).text_color(theme.muted_foreground).child(format::bytes(file.size)))
        });
        let shown = outbox.files().len().clamp(1, 5) as f32;
        v_flex()
            .gap_1()
            .child(heading(&format!("{} 个文件 · {}", outbox.files().len(), format::bytes(outbox.total_size())), theme).px_0())
            .child(
                div()
                    .id("taildrop-send-files")
                    .role(Role::List)
                    .aria_label("文件")
                    .max_h(px(shown * FILE_ROW + 2.))
                    .overflow_y_scroll()
                    .track_scroll(&self.files_scroll)
                    .child(rows(lines, theme)),
            )
    }

    fn endpoint_picker(&self, current: &str, m: &Model, cx: &Context<Self>) -> Picker {
        let label = current.to_owned();
        let this = cx.entity().downgrade();
        Picker::new(
            "taildrop-send-endpoint",
            move |open, cx| picker::field("端点", AppIcon::Tailscale, label, open, cx).into_any_element(),
            move |value, _, cx| {
                let tag = value.to_string();
                this.update(cx, |this, cx| {
                    if this.endpoint.as_deref() != Some(tag.as_str()) {
                        this.endpoint = Some(tag);
                        this.peer = None;
                        cx.notify();
                    }
                })
                .ok();
            },
        )
        .title("端点")
        .width(px(WIDTH - 48.))
        .selected(Some(current.to_owned()))
        .items(senders(m).map(|e| {
            let item = PickerItem::new(e.tag.clone());
            if e.tailnet_name.is_empty() { item } else { item.detail(e.tailnet_name.clone()) }
        }))
    }

    /// Device `index` of `peers` on endpoint `tag` of core session `session`; the arrows pick the
    /// next, Space or Enter this one.
    fn device(&self, (session, tag): (Option<SessionId>, &str), peers: &Rc<[Peer]>, index: usize, focus: &Rc<[FocusHandle]>, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let peer = &peers[index];
        let picked = self.peer.as_ref().is_some_and(|(s, t, id)| *s == session && t == tag && *id == peer.stable_id);
        let sky = sky_color();
        let ring = theme.ring;
        let (tag, all, keys) = (tag.to_owned(), peers.clone(), focus.clone());
        let select = move |this: &mut Self, index: usize, cx: &mut Context<Self>| {
            this.peer = Some((session, tag.clone(), all[index].stable_id.clone()));
            cx.notify();
        };
        let on_click = {
            let select = select.clone();
            cx.listener(move |this, _, _, cx| select(this, index, cx))
        };
        let count = peers.len();
        h_flex()
            .id(("taildrop-send-device", index))
            .role(Role::RadioButton)
            .aria_label(SharedString::from(peer.name().to_owned()))
            .aria_toggled(if picked { gpui_kit::Toggled::True } else { gpui_kit::Toggled::False })
            .track_focus(&focus[index])
            .focus_visible(move |s| s.shadow(focus_halo(ring)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let next = match event.keystroke.key.as_str() {
                    "space" | "enter" => index,
                    key => match tab_key(key, index, count, true) {
                        Some(next) => next,
                        None => return,
                    },
                };
                select(this, next, cx);
                window.focus(&keys[next], cx);
                cx.stop_propagation();
            }))
            .flex_shrink_0()
            .h(px(DEVICE_ROW))
            .px(px(10.))
            .gap(px(10.))
            .rounded(px(TILE_RADIUS))
            .border_1()
            .border_color(if picked { sky.opacity(if theme.is_dark() { 0.38 } else { 0.30 }) } else { gpui_kit::transparent_black() })
            .when(picked, |el| el.bg(tint(sky, theme)))
            .when(!picked, |el| el.cursor_pointer().hover(|s| s.bg(theme.list_hover)).active(|s| s.bg(control_press(theme))))
            .on_click(on_click)
            .child(badge(device_icon(&peer.os), sky, 26.))
            .child(two_lines(
                peer.name().to_owned().into(),
                div().truncate().child(peer.address().unwrap_or_default().to_owned()),
                picked,
                theme,
            ))
    }
}

impl Render for SendDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let theme = cx.theme();
        let endpoint = self.endpoint(m);
        let several = senders(m).nth(1).is_some();

        let mut body = v_flex().relative().gap_3().child(measure(self.height.clone())).child(self.files(m, theme));
        match endpoint {
            None => {
                let text = if m.is_starting_or_running() { "没有可发送文件的 Tailscale 端点" } else { "核心未运行" };
                body = body.child(note(text, false, theme));
            }
            Some(e) => {
                if several {
                    body = body.child(
                        h_flex()
                            .gap_3()
                            .child(div().flex_shrink_0().text_size(px(12.5)).text_color(theme.muted_foreground).child("端点"))
                            .child(div().flex_1().min_w_0().child(self.endpoint_picker(&e.tag, m, cx))),
                    );
                }
                let peers: Rc<[Peer]> = e.peers().filter(|p| e.can_send_to(p)).cloned().collect();
                if peers.is_empty() {
                    body = body.child(note("没有可接收文件的设备", false, theme));
                } else {
                    let picked = self.picked(m.tailscale.session, e).and_then(|id| peers.iter().position(|p| p.stable_id == id));
                    let focus = self.devices_focus.handles(peers.len(), picked.unwrap_or(0), cx);
                    let shown = peers.len().min(5) as f32;
                    body = body.child(
                        v_flex().gap_1().child(heading(&format!("设备 · {}", peers.len()), theme).px_0()).child(
                            v_flex()
                                .id("taildrop-send-devices")
                                .role(Role::RadioGroup)
                                .aria_label("设备")
                                .h(px(shown * (DEVICE_ROW + 3.) + 2. * FOCUS_RING_ROOM))
                                .ring_room()
                                .gap(px(3.))
                                .overflow_y_scroll()
                                .track_scroll(&self.devices_scroll)
                                .children((0..peers.len()).map(|i| self.device((m.tailscale.session, &e.tag), &peers, i, &focus, theme, cx))),
                        ),
                    );
                }
            }
        }
        body
    }
}
