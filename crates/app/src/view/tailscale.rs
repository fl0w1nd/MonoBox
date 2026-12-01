//! A Tailscale endpoint's page: a band with its state, login, exit node and force relay on top;
//! under it the endpoint's devices beside the picked device or Taildrop (files sent, arriving
//! and received).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use app_state::core::{Live, SessionId};
use app_state::core::tailscale::{Download, Endpoint, Inbox, InboxFile, Incoming, OutgoingFileProgress, OutgoingTransfer, PING_HISTORY, Path as Route, Peer, Ping};
use app_state::{format, paths};
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Bounds, ClipboardItem, Context, Div, ElementId, Entity, ExternalPaths, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions, Render, Role, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Task, Window, canvas, div, fill, point, px, size,
};

use super::Followed;
use super::picker::{self, Picker, PickerItem};
use super::widgets::{
    ALERT_HEIGHT, DIALOG_CHROME, Pressable, TILE_RADIUS, TabFocus, TactileSwitch, action_button, badge,
    bad_color, card, centered_top, control_press, danger_button, failure, focus_halo, good_color, grade_color, hairline,
    halo_dot, measure, node_background, primary_button, quiet_button, recessed_border, sky_color, tabular, tag, tint,
    tint_ink, untested_color, up_color,
};
use crate::assets::AppIcon;
use crate::model::Model;

const SPLIT_GAP: f32 = 14.;
const MASTER_WIDTH: f32 = 256.;
const DETAIL_PADDING_X: f32 = 18.;
const ROW_HEIGHT: f32 = 52.;
const EXIT_PICKER_WIDTH: f32 = 208.;
const QR_SIZE: f32 = 208.;

/// What the detail pane shows.
#[derive(Clone, PartialEq, Eq)]
enum Selection {
    Taildrop,
    Device(String),
}

/// A received file being copied out, and what follows once it is.
struct Transfer {
    live: Live<Download>,
    _settle: Task<()>,
}

/// Taildrop of the endpoint, while shown.
struct Taildrop {
    inbox: Followed<Inbox>,
    mark: Mark,
    /// Marks failed in a row.
    failures: u32,
}

/// Marking the inbox read.
enum Mark {
    /// Nothing marked since the inbox last had nothing unread.
    Idle,
    /// A mark in flight.
    Sending { _task: Task<()> },
    /// The core marked this many unread read; the inbox has not said so yet.
    Marked(u32),
    /// The last mark failed; another may be sent once the task ends.
    Backoff { _timer: Task<()> },
}

/// How long to wait after `failures` failed marks in a row before marking again.
fn mark_backoff(failures: u32) -> Duration {
    Duration::from_secs((1_u64 << failures.min(6)).min(60))
}

/// One Tailscale endpoint of one core session: made again when either changes, so that what is
/// picked here, what runs here and what the controls act on stay with that endpoint and session.
pub struct TailscaleView {
    model: Entity<Model>,
    session: Option<SessionId>,
    endpoint: Option<String>,
    /// The page is the one shown.
    shown: bool,
    /// `None` until picked: this device.
    selected: Option<Selection>,
    master_scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    master_focus: TabFocus,
    /// The ping to the picked device, by its stable ID.
    ping: Option<(String, Followed<Ping>)>,
    taildrop: Option<Taildrop>,
    /// By file name.
    downloads: HashMap<String, Transfer>,
}

/// What a page passes on to the page made for the same endpoint on another core session.
pub(super) struct Carry {
    selected: Option<Selection>,
}

impl TailscaleView {
    pub fn new(model: Entity<Model>, session: Option<SessionId>, endpoint: Option<String>, shown: bool, carry: Option<Carry>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, _, cx| {
            this.sync(cx);
            cx.notify();
        })
        .detach();
        let mut view = Self {
            model,
            session,
            endpoint,
            shown,
            selected: carry.and_then(|c| c.selected),
            master_scroll: ScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            master_focus: TabFocus::default(),
            ping: None,
            taildrop: None,
            downloads: HashMap::new(),
        };
        view.sync(cx);
        view
    }

    /// The core session the page shows.
    pub fn session(&self) -> Option<SessionId> {
        self.session
    }

    /// The tag of the endpoint shown.
    pub fn endpoint(&self) -> Option<&str> {
        self.endpoint.as_deref()
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub(super) fn carry(&self) -> Carry {
        Carry { selected: self.selected.clone() }
    }

    /// Shows Taildrop.
    #[cfg(windows)]
    pub fn show_taildrop(&mut self, cx: &mut Context<Self>) {
        self.select(Selection::Taildrop, cx);
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            self.sync(cx);
        }
    }

    /// The endpoint as the page's session reports it.
    fn endpoint_in<'a>(&self, m: &'a Model) -> Option<&'a Endpoint> {
        m.tailscale.endpoint(self.endpoint.as_deref()?).filter(|_| m.tailscale.session == self.session)
    }

    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&selection) {
            return;
        }
        self.selected = Some(selection);
        self.detail_scroll.set_offset(point(px(0.), px(0.)));
        self.sync(cx);
        cx.notify();
    }

    /// Follows the inbox while Taildrop is shown and marks what arrived read; stops a ping while
    /// the page is hidden, and drops it when its device is no longer picked or online.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let endpoint = self.endpoint_in(m);
        let offered = endpoint.is_some_and(|e| e.running() && (e.has_taildrop() || m.tailscale.outgoing_transfers_of(&e.tag).next().is_some()));
        let showing = self.shown && offered && self.selected == Some(Selection::Taildrop);
        let unread = endpoint.map_or(0, |e| e.unread_files);
        let pinged_online = self.ping.as_ref().is_some_and(|(id, _)| {
            self.selected.as_ref() == Some(&Selection::Device(id.clone())) && endpoint.and_then(|e| e.peer(id)).is_some_and(|p| p.online)
        });
        if !pinged_online {
            self.ping = None;
        } else if let Some((_, ping)) = &self.ping
            && !self.shown
            && ping.get().running
        {
            ping.stop();
        }
        let (Some(tag), true) = (self.endpoint.clone(), showing) else {
            self.taildrop = None;
            return;
        };
        if self.taildrop.is_none() {
            let inbox = m.taildrop_inbox(self.session, &tag);
            self.taildrop = Some(Taildrop { inbox: Followed::new(inbox, cx), mark: Mark::Idle, failures: 0 });
        }
        let Some(taildrop) = &mut self.taildrop else { return };
        let send = match taildrop.mark {
            Mark::Sending { .. } => false,
            _ if unread == 0 => {
                taildrop.mark = Mark::Idle;
                taildrop.failures = 0;
                false
            }
            Mark::Idle => true,
            Mark::Marked(marked) => marked != unread,
            Mark::Backoff { .. } => false,
        };
        if send {
            let session = self.session;
            let call = self.model.update(cx, |m, cx| m.mark_taildrop_read(session, &tag, cx));
            let task = cx.spawn(async move |this, cx| {
                let done = call.await;
                this.update(cx, |this, cx| this.mark_settled(unread, done, cx)).ok();
            });
            taildrop.mark = Mark::Sending { _task: task };
        }
    }

    /// Takes the outcome of marking `unread` files read: on success waits for the inbox to say
    /// so, on failure waits [`mark_backoff`] before another mark may be sent.
    fn mark_settled(&mut self, unread: u32, done: bool, cx: &mut Context<Self>) {
        let Some(taildrop) = &mut self.taildrop else { return };
        if done {
            taildrop.failures = 0;
            taildrop.mark = Mark::Marked(unread);
        } else {
            taildrop.failures += 1;
            let wait = mark_backoff(taildrop.failures);
            let timer = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| {
                    if let Some(taildrop) = &mut this.taildrop {
                        taildrop.mark = Mark::Idle;
                    }
                    this.sync(cx);
                })
                .ok();
            });
            taildrop.mark = Mark::Backoff { _timer: timer };
        }
        self.sync(cx);
    }

    fn retry_inbox(&mut self, cx: &mut Context<Self>) {
        let Some(tag) = self.endpoint.clone() else { return };
        if self.taildrop.is_none() {
            return;
        }
        let inbox = self.model.read(cx).taildrop_inbox(self.session, &tag);
        let inbox = Followed::new(inbox, cx);
        if let Some(taildrop) = &mut self.taildrop {
            taildrop.inbox = inbox;
        }
        cx.notify();
    }

    /// Starts or stops pinging `peer`.
    fn toggle_ping(&mut self, peer: &Peer, cx: &mut Context<Self>) {
        let (Some(tag), Some(address)) = (self.endpoint.clone(), peer.address()) else { return };
        if let Some((id, ping)) = &self.ping
            && *id == peer.stable_id
            && ping.get().running
        {
            ping.stop();
        } else {
            let live = self.model.read(cx).ping(self.session, &tag, address);
            self.ping = Some((peer.stable_id.clone(), Followed::new(live, cx)));
        }
        cx.notify();
    }

    /// Sends `paths` to device `stable_id` and shows the transfer.
    fn send(&mut self, stable_id: &str, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(tag) = self.endpoint.clone() else { return };
        let Some(peer) = self.endpoint_in(self.model.read(cx)).and_then(|e| e.peer(stable_id)).cloned() else { return };
        let session = self.session;
        if self.model.update(cx, |m, cx| m.send_taildrop_files(session, &tag, &peer, paths, cx)) {
            self.select(Selection::Taildrop, cx);
        }
    }

    fn pick_files(&mut self, stable_id: String, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("发送".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            this.update(cx, |this, cx| this.send(&stable_id, paths, cx)).ok();
        })
        .detach();
    }

    /// Opens received file `name` with its app, copied first to a folder of its own.
    fn open_file(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(file_name) = Path::new(name).file_name() else { return };
        match paths::create_taildrop_temp_dir() {
            Ok(folder) => self.download(name, folder.join(file_name), true, cx),
            Err(error) => self.model.update(cx, |m, cx| m.show_error(format!("打开 {name}"), error, cx)),
        }
    }

    /// Saves received file `name` where the user picks.
    fn save_file(&mut self, name: &str, cx: &mut Context<Self>) {
        let path = cx.prompt_for_new_path(&paths::downloads(), Some(name));
        let name = name.to_owned();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = path.await else { return };
            this.update(cx, |this, cx| this.download(&name, path, false, cx)).ok();
        })
        .detach();
    }

    /// Copies received file `name` to `path`; `open` opens it once copied.
    fn download(&mut self, name: &str, path: PathBuf, open: bool, cx: &mut Context<Self>) {
        let Some(tag) = self.endpoint.clone() else { return };
        if self.downloads.contains_key(name) {
            return;
        }
        let live = self.model.read(cx).download_taildrop_file(self.session, &tag, name, path.clone());
        let mut changes = live.subscribe();
        let key = name.to_owned();
        let settle = cx.spawn(async move |this, cx| {
            loop {
                if !changes.borrow_and_update().running {
                    break;
                }
                if this.update(cx, |_, cx| cx.notify()).is_err() || changes.changed().await.is_err() {
                    return;
                }
            }
            let (done, error) = {
                let state = changes.borrow();
                (state.done, state.error.clone())
            };
            this.update(cx, |this, cx| {
                this.downloads.remove(&key);
                match error {
                    Some(error) => {
                        let operation = if open { format!("打开 {key}") } else { format!("保存 {key}") };
                        this.model.update(cx, |m, cx| m.show_error(operation, error, cx));
                    }
                    None if done && open => cx.open_with_system(&path),
                    None => {}
                }
                cx.notify();
            })
            .ok();
        });
        self.downloads.insert(name.to_owned(), Transfer { live, _settle: settle });
        cx.notify();
    }
}

impl Render for TailscaleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.clone();
        let m = model.read(cx);
        let theme = cx.theme();
        let Some(e) = self.endpoint_in(m) else {
            return v_flex()
                .w_full()
                .child(card(theme).child(div().text_sm().text_color(theme.muted_foreground).child(m.awaiting_core())))
                .into_any_element();
        };
        let band = self.band(e, m.tailscale.force_relay, theme, cx);
        if !e.running() {
            return v_flex().w_full().child(band).into_any_element();
        }
        let taildrop = e.has_taildrop() || m.tailscale.outgoing_transfers_of(&e.tag).next().is_some();
        // A device that went away leaves this device picked.
        let selection = match &self.selected {
            Some(Selection::Taildrop) if taildrop => Selection::Taildrop,
            Some(Selection::Device(id)) if e.peer(id).is_some() => Selection::Device(id.clone()),
            _ => match e.self_peer.as_ref().or_else(|| e.peers().next()) {
                Some(peer) => Selection::Device(peer.stable_id.clone()),
                None if taildrop => Selection::Taildrop,
                None => return v_flex().w_full().child(band).into_any_element(),
            },
        };
        let master = self.master(e, m, taildrop, &selection, theme, cx);
        let detail = match &selection {
            Selection::Taildrop => self.taildrop(e, m, theme, cx).into_any_element(),
            Selection::Device(id) => {
                let peer = e.peer(id).expect("picked device listed");
                self.device(e, peer, theme, cx).into_any_element()
            }
        };
        v_flex()
            .size_full()
            .gap(px(SPLIT_GAP))
            .child(band)
            .child(h_flex().flex_1().min_h_0().gap(px(SPLIT_GAP)).child(master).child(detail))
            .into_any_element()
    }
}

/// Status band.
impl TailscaleView {
    fn band(&self, e: &Endpoint, force_relay: Option<bool>, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let color = e.state.grade().map_or(theme.muted_foreground, grade_color);
        let second = if e.tailnet_name.is_empty() { e.tag.clone() } else { e.tailnet_name.clone() };
        let login = (!e.auth_url.is_empty()).then(|| {
            let url = e.auth_url.clone();
            let web = url.starts_with("https://") || url.starts_with("http://");
            let (model, session, tag) = (self.model.clone(), self.session, e.tag.clone());
            h_flex()
                .gap_2()
                .child(action_button("tailscale-login-qr", cx).icon(Icon::new(AppIcon::QrCode)).label("二维码").on_click(move |_, window, cx| {
                    open_login_code(model.clone(), session, tag.clone(), window, cx)
                }))
                .when(web, |el| {
                    el.child(primary_button("tailscale-login").icon(Icon::new(AppIcon::ExternalLink)).label("登录").on_click(move |_, _, cx| cx.open_url(&url)))
                })
        });
        let exit = (e.running() && (e.exit_node.is_some() || e.exit_nodes().next().is_some())).then(|| {
            labelled("出口节点", div().w(px(EXIT_PICKER_WIDTH)).child(self.exit_picker(e)), theme)
        });
        let relay = force_relay.filter(|_| e.running()).map(|on| {
            let (model, session) = (self.model.clone(), self.session);
            labelled(
                "强制中继",
                TactileSwitch::new("tailscale-force-relay").checked(on).accessibility_label("强制中继").on_click(move |on: &bool, _, cx| {
                    let on = *on;
                    model.update(cx, |m, cx| m.set_force_relay(session, on, cx));
                }),
                theme,
            )
        });
        card(theme)
            .id("tailscale-status")
            .role(Role::Group)
            .aria_label("状态")
            .flex_shrink_0()
            .px_4()
            .py_3()
            .child(
                h_flex()
                    .gap_3()
                    .child(badge(AppIcon::Tailscale, sky_color(), 32.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .child(halo_dot(color))
                                    .child(div().text_size(px(14.5)).font_weight(FontWeight::SEMIBOLD).child(e.state.text())),
                            )
                            .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(second)),
                    )
                    .children(login)
                    .children(relay)
                    .children(exit),
            )
    }

    fn exit_picker(&self, e: &Endpoint) -> Picker {
        let current = e.exit_node.as_ref().map(|p| p.stable_id.clone()).unwrap_or_default();
        let name = |p: &Peer| [p.name(), p.address().unwrap_or_default(), &p.stable_id].into_iter().find(|n| !n.is_empty()).unwrap_or_default().to_owned();
        let label = e.exit_node.as_ref().map_or_else(|| "不使用".to_owned(), name);
        // The node in use stays listed after it stops offering.
        let gone = e.exit_node.as_ref().filter(|n| !e.exit_nodes().any(|p| p.stable_id == n.stable_id));
        let (model, session, tag) = (self.model.clone(), self.session, e.tag.clone());
        Picker::new(
            "tailscale-exit-node",
            move |open, cx| picker::field("出口节点", AppIcon::Signpost, label, open, cx).into_any_element(),
            move |value, _, cx| {
                let id = value.to_string();
                model.update(cx, |m, cx| m.set_exit_node(session, &tag, &id, cx));
            },
        )
        .title("出口节点")
        .width(px(EXIT_PICKER_WIDTH + 40.))
        .selected(Some(current))
        .items(std::iter::once(PickerItem::new("").label("不使用")).chain(gone.into_iter().chain(e.exit_nodes()).enumerate().map(|(i, p)| {
            let item = PickerItem::new(p.stable_id.clone()).label(name(p)).detail(p.address().unwrap_or_default().to_owned());
            let item = if p.online { item } else { item.trailing("离线", None) };
            if i == 0 { item.apart() } else { item }
        })))
    }
}

/// A muted name before a control.
fn labelled(name: &'static str, control: impl IntoElement, theme: &Theme) -> Div {
    h_flex().flex_shrink_0().gap_2().child(div().text_size(px(12.5)).text_color(theme.muted_foreground).child(name)).child(control)
}

/// The devices list.
impl TailscaleView {
    fn master(&self, e: &Endpoint, m: &Model, taildrop: bool, selection: &Selection, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        // Rows in order, with the headings over the groups.
        let mut order: Vec<Selection> = Vec::new();
        if taildrop {
            order.push(Selection::Taildrop);
        }
        order.extend(e.self_peer.iter().chain(e.peers()).map(|p| Selection::Device(p.stable_id.clone())));
        let order: Rc<[Selection]> = order.into();
        let active = order.iter().position(|s| s == selection).unwrap_or(0);
        let focus = self.master_focus.handles(order.len(), active, cx);
        let count = e.peers().count() + e.self_peer.iter().count();

        let row = |index: usize, label: SharedString, content: Div, drop_to: Option<String>| {
            let item = order[index].clone();
            let picked = index == active;
            let (keys, all) = (focus.clone(), order.clone());
            let sky = sky_color();
            let (ring, drop_fill) = (theme.ring, tint(sky, theme));
            content
                .id(("tailscale-row", index))
                .role(Role::Tab)
                .aria_label(label)
                .aria_selected(picked)
                .track_focus(&focus[index])
                .focus_visible(move |s| s.shadow(focus_halo(ring)))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let Some(next) = super::widgets::tab_key(&event.keystroke.key, index, all.len(), true) else { return };
                    this.select(all[next].clone(), cx);
                    window.focus(&keys[next], cx);
                    cx.stop_propagation();
                }))
                .flex_shrink_0()
                .h(px(ROW_HEIGHT))
                .px(px(10.))
                .gap(px(10.))
                .rounded(px(TILE_RADIUS))
                .border_1()
                .border_color(if picked { sky.opacity(if theme.is_dark() { 0.38 } else { 0.30 }) } else { gpui_kit::transparent_black() })
                .when(picked, |el| el.bg(tint(sky, theme)))
                .when(!picked, |el| el.cursor_pointer().hover(|s| s.bg(theme.list_hover)).active(|s| s.bg(control_press(theme))))
                .on_click(cx.listener(move |this, _, _, cx| this.select(item.clone(), cx)))
                .when_some(drop_to, |el, id| {
                    el.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(drop_fill).border_color(sky))
                        .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| this.send(&id, paths.paths().to_vec(), cx)))
                })
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        let mut index = 0;
        if taildrop {
            let picked = active == index;
            let (status, notice) = taildrop_status(e, m);
            rows.push(
                row(
                    index,
                    "Taildrop".into(),
                    h_flex()
                        .child(badge(AppIcon::TrayArrowDown, up_color(), 28.))
                        .child(two_lines("Taildrop".into(), div().child(status), picked, theme))
                        .children(notice.map(|(text, color)| count_chip(text, color))),
                    None,
                )
                .into_any_element(),
            );
            index += 1;
        }
        let now = format::now_ms();
        let device = |peer: &Peer, this_device: bool, index: usize| {
            let picked = active == index;
            let drop_to = (!this_device && e.can_send_to(peer)).then(|| peer.stable_id.clone());
            let note = peer_tag(peer, now, theme);
            row(
                index,
                peer.name().to_owned().into(),
                h_flex()
                    .child(badge(device_icon(&peer.os), if peer.online { sky_color() } else { theme.muted_foreground }, 28.))
                    .child(two_lines(
                        peer.name().to_owned().into(),
                        h_flex()
                            .min_w_0()
                            .gap_1p5()
                            .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(if peer.online { good_color() } else { untested_color(theme) }))
                            .child(div().min_w_0().truncate().child(peer.address().unwrap_or_default().to_owned())),
                        picked,
                        theme,
                    ))
                    .children(note),
                drop_to,
            )
            .into_any_element()
        };
        if let Some(self_peer) = &e.self_peer {
            rows.push(heading("本机", theme).into_any_element());
            rows.push(device(self_peer, true, index));
            index += 1;
        }
        for user in &e.users {
            rows.push(heading(&format!("{} · {}", user.name, user.peers.len()), theme).into_any_element());
            for peer in &user.peers {
                rows.push(device(peer, false, index));
                index += 1;
            }
        }

        let header = h_flex()
            .h(px(44.))
            .pl(px(14.))
            .pr(px(10.))
            .flex_shrink_0()
            .gap_1p5()
            .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("设备"))
            .child(count_badge(count, theme));
        card(theme)
            .id("tailscale-devices")
            .w(px(MASTER_WIDTH))
            .h_full()
            .flex_shrink_0()
            .p_0()
            .gap_0()
            .overflow_hidden()
            .child(header)
            .child(div().h(px(1.)).flex_shrink_0().bg(hairline(theme)))
            .child(
                v_flex()
                    .id("tailscale-device-list")
                    .role(Role::TabList)
                    .aria_label("设备")
                    .flex_1()
                    .min_h_0()
                    .p(px(6.))
                    .gap(px(3.))
                    .overflow_y_scroll()
                    .track_scroll(&self.master_scroll)
                    .children(rows),
            )
    }
}

/// A row's name over its second line.
pub(super) fn two_lines(title: SharedString, second: impl IntoElement, picked: bool, theme: &Theme) -> Div {
    let sky = sky_color();
    let title_ink: Hsla = if picked && !theme.is_dark() { gpui_kit::rgb(0x0c4a6e).into() } else { theme.foreground };
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(div().truncate().text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).text_color(title_ink).child(title))
        .child(
            div()
                .min_w_0()
                .text_size(px(11.5))
                .font_features(tabular())
                .text_color(if picked { tint_ink(sky, theme) } else { theme.muted_foreground })
                .child(second),
        )
}

pub(super) fn heading(text: &str, theme: &Theme) -> Div {
    div()
        .flex_shrink_0()
        .px(px(10.))
        .pt_2()
        .pb_1()
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(tabular())
        .text_color(theme.muted_foreground)
        .truncate()
        .child(text.to_owned())
}

/// A count in white on `color`: files not yet seen, or `!` for a failure.
fn count_chip(text: String, color: Hsla) -> Div {
    div()
        .flex_shrink_0()
        .h(px(18.))
        .min_w(px(18.))
        .px(px(6.))
        .rounded_full()
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(tabular())
        .text_color(gpui_kit::white())
        .child(text)
}

/// A quiet count beside a card's title.
fn count_badge(count: usize, theme: &Theme) -> Div {
    div()
        .h(px(18.))
        .min_w(px(18.))
        .px(px(6.))
        .rounded_full()
        .bg(theme.foreground.opacity(0.055))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .font_features(tabular())
        .text_color(theme.muted_foreground)
        .child(count.to_string())
}

/// What Taildrop is doing, and what waits there: a failed send, else files not yet seen.
fn taildrop_status(e: &Endpoint, m: &Model) -> (String, Option<(String, Hsla)>) {
    let sending = m.tailscale.outgoing_transfers_of(&e.tag).any(|s| !s.finished);
    let status = if e.receiving_files > 0 {
        "接收中".to_owned()
    } else if sending {
        "发送中".to_owned()
    } else if e.waiting_files > 0 {
        format!("{} 个文件", e.waiting_files)
    } else {
        "无文件".to_owned()
    };
    let notice = if m.tailscale.send_failed(&e.tag) {
        Some(("!".to_owned(), bad_color()))
    } else {
        (e.unread_files > 0).then(|| (e.unread_files.to_string(), sky_color()))
    };
    (status, notice)
}

/// The one fact a device's row shows beside its name: an expired key, else for an online device
/// the exit node in use, a key expiring soon, a shared device or SSH.
fn peer_tag(peer: &Peer, now: i64, theme: &Theme) -> Option<Div> {
    if peer.expired {
        return Some(tag("已过期", bad_color(), theme));
    }
    if !peer.online {
        return None;
    }
    if peer.exit_node {
        Some(tag("出口节点", sky_color(), theme))
    } else if let Some(at) = peer.expires_soon(now) {
        Some(tag(format!("{}到期", format::relative(now, at)), super::widgets::fair_color(), theme))
    } else if peer.shared {
        Some(tag("共享", super::widgets::amber_color(), theme))
    } else if peer.ssh {
        Some(tag("SSH", good_color(), theme))
    } else {
        None
    }
}

pub(super) fn device_icon(os: &str) -> AppIcon {
    match os.to_ascii_lowercase().as_str() {
        "ios" | "android" | "tvos" => AppIcon::DeviceMobile,
        "linux" | "freebsd" | "openbsd" | "illumos" | "solaris" | "plan9" => AppIcon::Server,
        _ => AppIcon::Desktop,
    }
}

/// The header of the detail pane: a badge, the title over a second line, and what follows.
fn detail_header(icon: AppIcon, color: Hsla, title: String, second: Option<String>, trailing: impl IntoIterator<Item = AnyElement>, theme: &Theme) -> Div {
    h_flex()
        .flex_shrink_0()
        .px(px(DETAIL_PADDING_X))
        .pt(px(15.))
        .pb(px(13.))
        .gap_2p5()
        .child(badge(icon, color, 28.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().truncate().text_base().font_weight(FontWeight::BOLD).child(title))
                .children(second.map(|s| div().truncate().text_xs().text_color(theme.muted_foreground).child(s))),
        )
        .children(trailing)
}

fn detail_card(id: &'static str, header: Div, body: Div, scroll: &ScrollHandle, theme: &Theme) -> impl IntoElement {
    card(theme)
        .id(id)
        .flex_1()
        .min_w_0()
        .h_full()
        .p_0()
        .gap_0()
        .overflow_hidden()
        .child(header)
        .child(div().h(px(1.)).flex_shrink_0().bg(hairline(theme)))
        .child(
            body.id("tailscale-detail-scroll")
                .flex_1()
                .min_h_0()
                .px(px(DETAIL_PADDING_X))
                .pt(px(14.))
                .pb(px(16.))
                .gap_4()
                .overflow_y_scroll()
                .track_scroll(scroll),
        )
}

/// A titled part of the detail pane, its title's line carrying `action`.
fn section(title: &str, action: Option<AnyElement>, content: impl IntoElement, theme: &Theme) -> Div {
    v_flex()
        .gap(px(7.))
        .child(
            h_flex()
                .min_h(px(16.))
                .gap_2()
                .child(div().flex_1().text_size(px(11.5)).line_height(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(title.to_owned()))
                .children(action),
        )
        .child(content)
}

/// Rows on a recessed tile, a hairline between them.
pub(super) fn rows(items: impl IntoIterator<Item = Div>, theme: &Theme) -> Div {
    v_flex()
        .rounded(px(TILE_RADIUS))
        .bg(node_background(theme))
        .border_1()
        .border_color(recessed_border(theme))
        .children(items.into_iter().enumerate().map(|(i, row)| row.when(i > 0, |el| el.border_t_1().border_color(hairline(theme)))))
}

/// A fact: its name and the value.
fn fact(name: impl Into<SharedString>, value: impl Into<SharedString>, theme: &Theme) -> Div {
    h_flex()
        .min_h(px(36.))
        .px_3()
        .gap_3()
        .child(div().w(px(96.)).flex_shrink_0().text_size(px(12.5)).text_color(theme.muted_foreground).child(name.into()))
        .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).font_features(tabular()).child(value.into()))
}

/// A [`fact`] worth pasting, with a copy button.
fn copyable(id: &'static str, name: &'static str, value: impl Into<SharedString>, theme: &Theme, cx: &App) -> Div {
    let value: SharedString = value.into();
    let label = SharedString::from(format!("复制{name}"));
    fact(name, value.clone(), theme).child(
        quiet_button(id, cx)
            .xsmall()
            .tooltip(label.clone())
            .accessibility_label(label)
            .icon(Icon::new(AppIcon::Copy))
            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(value.to_string()))),
    )
}

/// A line of quiet text on a recessed tile, with a spinner while something is underway.
pub(super) fn note(text: impl Into<SharedString>, busy: bool, theme: &Theme) -> Div {
    h_flex()
        .min_h(px(36.))
        .px_3()
        .gap_2()
        .rounded(px(TILE_RADIUS))
        .bg(node_background(theme))
        .border_1()
        .border_color(recessed_border(theme))
        .text_size(px(12.5))
        .text_color(theme.muted_foreground)
        .when(busy, |el| el.child(Spinner::new().color(theme.muted_foreground).with_size(px(12.))))
        .child(text.into())
}

/// A small push button on a section's title line.
fn section_button(id: impl Into<ElementId>, icon: AppIcon, label: &'static str, cx: &App) -> gpui_kit::component::button::Button {
    action_button(id, cx).xsmall().h(px(24.)).px_2().rounded(px(7.)).icon(Icon::new(icon)).label(label)
}

/// A device's details.
impl TailscaleView {
    fn device(&self, e: &Endpoint, peer: &Peer, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let this_device = e.self_peer.as_ref().is_some_and(|t| t.stable_id == peer.stable_id);
        let now = format::now_ms();
        let state = if this_device {
            tag("本机", sky_color(), theme)
        } else if peer.online {
            tag("在线", good_color(), theme)
        } else {
            tag("离线", theme.muted_foreground, theme)
        };
        let logout = (this_device && !e.key_auth).then(|| {
            let (model, tag, tailnet_name) = (self.model.clone(), e.tag.clone(), if e.tailnet_name.is_empty() { e.tag.clone() } else { e.tailnet_name.clone() });
            let session = self.session;
            danger_button("tailscale-logout")
                .icon(Icon::new(AppIcon::SignOut))
                .label("退出登录")
                .on_click(move |_, window, cx| confirm_logout(model.clone(), session, tag.clone(), tailnet_name.clone(), window, cx))
                .into_any_element()
        });
        let second = (!peer.dns_name.is_empty()).then(|| peer.dns_name.clone());
        let color = if peer.online { sky_color() } else { theme.muted_foreground };
        let header = detail_header(device_icon(&peer.os), color, peer.name().to_owned(), second, [state.into_any_element()].into_iter().chain(logout), theme);

        let mut body = v_flex();
        if this_device && !e.tailnet_name.is_empty() {
            body = body.child(section("网络", None, rows([fact("名称", e.tailnet_name.clone(), theme)], theme), theme));
        }
        let mut addresses = Vec::new();
        if !peer.dns_name.is_empty() {
            addresses.push(copyable("copy-magic-dns", "MagicDNS", peer.dns_name.clone(), theme, cx));
        }
        addresses.push(copyable("copy-host-name", "主机名", peer.host_name.clone(), theme, cx));
        if let Some(ip) = peer.ipv4() {
            addresses.push(copyable("copy-ipv4", "IPv4", ip.to_owned(), theme, cx));
        }
        if let Some(ip) = peer.ipv6() {
            addresses.push(copyable("copy-ipv6", "IPv6", ip.to_owned(), theme, cx));
        }
        body = body.child(section("地址", None, rows(addresses, theme), theme));
        if !this_device && peer.online && peer.address().is_some() {
            body = body.child(self.ping_section(peer, theme, cx));
        }
        if !this_device && e.can_send_to(peer) {
            body = body.child(section("Taildrop", None, self.drop_zone(peer, theme, cx), theme));
        }
        let key = if peer.expired {
            "已过期".to_owned()
        } else {
            peer.key_expiry.map_or_else(|| "不过期".to_owned(), |at| format!("{} · {}", format::date(at), format::relative(now, at)))
        };
        let mut details = Vec::new();
        if !peer.os.is_empty() {
            details.push(fact("系统", peer.os.clone(), theme));
        }
        details.push(fact("密钥到期", key, theme));
        if let Some(at) = peer.last_seen.filter(|_| !peer.online) {
            details.push(fact("最后在线", format!("{} · {}", format::date_time(at), format::relative(now, at)), theme));
        }
        if peer.advertises_exit_node {
            details.push(fact("出口节点", if peer.exit_node { "使用中" } else { "可用" }, theme));
        }
        if peer.shared {
            details.push(fact("共享", "是", theme));
        }
        body = body.child(section("详情", None, rows(details, theme), theme));
        detail_card("tailscale-device", header, body, &self.detail_scroll, theme)
    }

    fn ping_section(&self, peer: &Peer, theme: &Theme, cx: &Context<Self>) -> Div {
        let state = self.ping.as_ref().filter(|(id, _)| *id == peer.stable_id).map(|(_, ping)| ping.get().clone());
        let running = state.as_ref().is_some_and(|p| p.running);
        let target = peer.clone();
        let button = section_button("tailscale-ping", if running { AppIcon::Stop } else { AppIcon::Play }, if running { "停止" } else { "开始" }, cx)
            .accessibility_label(if running { "停止 Ping" } else { "开始 Ping" })
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_ping(&target, cx)));
        let content = match &state {
            Some(ping) if ping.latest().is_some() => {
                let latest = ping.latest().expect("checked");
                let mut lines = vec![fact(latest.path.text(), format!("{:.1} ms", latest.latency_ms), theme)];
                match &latest.path {
                    Route::Direct { endpoint } if !endpoint.is_empty() => lines.push(copyable("copy-endpoint", "端点", endpoint.clone(), theme, cx)),
                    Route::PeerRelay { relay } => lines.push(fact("对等中继", relay.clone(), theme)),
                    Route::Derp { region } if !region.is_empty() => lines.push(fact("DERP 区域", region.clone(), theme)),
                    _ => {}
                }
                if let Some(error) = &ping.error {
                    lines.push(h_flex().min_h(px(36.)).px_3().text_size(px(12.5)).text_color(bad_color()).child(error.text()));
                }
                lines.push(div().px_3().pt_2p5().pb_2().child(ping_bars(ping)));
                rows(lines, theme).into_any_element()
            }
            Some(Ping { error: Some(error), .. }) => failure("Ping 失败", error, theme).into_any_element(),
            Some(ping) if ping.running => note("正在连接", true, theme).into_any_element(),
            _ => note("无数据", false, theme).into_any_element(),
        };
        section("Ping", Some(button.into_any_element()), content, theme)
    }

    fn drop_zone(&self, peer: &Peer, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let (pick, drop) = (peer.stable_id.clone(), peer.stable_id.clone());
        let sky = sky_color();
        let (drop_fill, hover_fill) = (tint(sky, theme), node_background(theme).blend(super::widgets::control_hover(theme)));
        v_flex()
            .id("tailscale-drop")
            .role(Role::Button)
            .aria_label("发送文件")
            .h(px(76.))
            .items_center()
            .justify_center()
            .gap_1p5()
            .rounded(px(TILE_RADIUS))
            .bg(node_background(theme))
            .border_1()
            .border_dashed()
            .border_color(super::widgets::control_border(theme))
            .text_color(theme.muted_foreground)
            .pressable(theme)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_fill))
            .active(|s| s.bg(control_press(theme)))
            .on_click(cx.listener(move |this, _, _, cx| this.pick_files(pick.clone(), cx)))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(drop_fill).border_color(sky).text_color(sky))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| this.send(&drop, paths.paths().to_vec(), cx)))
            .child(Icon::new(AppIcon::FileArrowUp).size(px(18.)))
            .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).child("发送文件"))
    }
}

/// The last pings' latencies as bars, newest on the right: green direct, blue relayed.
fn ping_bars(ping: &Ping) -> impl IntoElement {
    let peak = ping.replies.iter().map(|r| r.latency_ms).fold(1., f64::max);
    let padding = PING_HISTORY.saturating_sub(ping.replies.len());
    h_flex()
        .h(px(44.))
        .items_end()
        .gap(px(2.))
        .children((0..padding).map(|_| div().flex_1()))
        .children(ping.replies.iter().map(move |r| {
            let color = if matches!(r.path, Route::Direct { .. }) { good_color() } else { sky_color() };
            div()
                .flex_1()
                .min_h(px(2.))
                .h(gpui_kit::relative((r.latency_ms / peak) as f32))
                .rounded_t(px(2.))
                .bg(color.opacity(0.85))
        }))
}

/// Logs out of endpoint `tag` on the session that reported it.
fn confirm_logout(model: Entity<Model>, session: Option<SessionId>, tag: String, network: String, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, move |alert, window, _| {
        let (model, tag) = (model.clone(), tag.clone());
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title("退出登录？")
            .description(format!("本机会离开 {network}。"))
            .ok_text("退出登录")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.tailscale_logout(session, &tag, cx));
                true
            })
    });
}

/// Deletes received files `names` on the session that listed them.
fn confirm_delete(model: Entity<Model>, session: Option<SessionId>, tag: String, names: Vec<String>, window: &mut Window, cx: &mut App) {
    let (title, description) = match names.as_slice() {
        [name] => (format!("删除“{name}”？"), "收到的文件会被删除，不能撤销。".to_owned()),
        _ => ("删除全部文件？".to_owned(), format!("{} 个收到的文件会被删除，不能撤销。", names.len())),
    };
    window.open_alert_dialog(cx, move |alert, window, _| {
        let (model, tag, names) = (model.clone(), tag.clone(), names.clone());
        alert
            .confirm()
            .margin_top(centered_top(window, ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title(title.clone())
            .description(description.clone())
            .ok_text("删除")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, _, cx| {
                model.update(cx, |m, cx| m.delete_taildrop_files(session, &tag, names.clone(), cx));
                true
            })
    });
}

/// Taildrop.
impl TailscaleView {
    fn taildrop(&self, e: &Endpoint, m: &Model, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let inbox = self.taildrop.as_ref().map(|t| t.inbox.get().clone()).unwrap_or_default();
        let outgoing_transfers: Vec<&OutgoingTransfer> = m.tailscale.outgoing_transfers_of(&e.tag).collect();
        let delete_all = (self.taildrop.is_some() && !inbox.files.is_empty()).then(|| {
            let (model, session, tag, names) = (self.model.clone(), self.session, e.tag.clone(), inbox.files.iter().map(|f| f.name.clone()).collect::<Vec<_>>());
            danger_button("taildrop-delete-all")
                .icon(Icon::new(AppIcon::Delete))
                .label("全部删除")
                .on_click(move |_, window, cx| confirm_delete(model.clone(), session, tag.clone(), names.clone(), window, cx))
                .into_any_element()
        });
        let header = detail_header(AppIcon::TrayArrowDown, up_color(), "Taildrop".to_owned(), None, delete_all, theme);

        let mut body = v_flex();
        for send in &outgoing_transfers {
            let id = send.id;
            let (icon, label) = if send.finished { (AppIcon::Close, "关闭") } else { (AppIcon::Stop, "取消") };
            let close = section_button(SharedString::from(format!("taildrop-send-{id}")), icon, label, cx).on_click(cx.listener(move |this, _, _, cx| {
                this.model.update(cx, |m, _| m.close_taildrop_send(id));
                cx.notify();
            }));
            let lines = send.files.iter().map(|f| sent_row(send, f, theme));
            body = body.child(section(&format!("发送到 {} · {}", send.peer, send.files.len()), Some(close.into_any_element()), rows(lines, theme), theme));
        }
        if !inbox.receiving.is_empty() {
            let lines = inbox.receiving.iter().enumerate().map(|(i, file)| self.incoming_row(&e.tag, i, file, theme, cx));
            body = body.child(section(&format!("接收 · {}", inbox.receiving.len()), None, rows(lines, theme), theme));
        }
        if !inbox.files.is_empty() {
            let now = format::now_ms();
            let lines = inbox.files.iter().enumerate().map(|(i, file)| self.file_row(&e.tag, i, file, now, theme, cx));
            body = body.child(section(&format!("文件 · {}", inbox.files.len()), None, rows(lines, theme), theme));
        }
        if let Some(error) = &inbox.error {
            let retry = section_button("taildrop-retry", AppIcon::Refresh, "重试", cx).on_click(cx.listener(|this, _, _, cx| this.retry_inbox(cx)));
            body = body.child(section("收件箱", Some(retry.into_any_element()), failure("读取失败", error, theme), theme));
        } else if !inbox.loaded {
            body = body.child(note("正在读取", true, theme));
        } else if outgoing_transfers.is_empty() && inbox.receiving.is_empty() && inbox.files.is_empty() {
            body = body.child(note("无文件", false, theme));
        }
        detail_card("tailscale-taildrop", header, body, &self.detail_scroll, theme)
    }

    fn incoming_row(&self, tag: &str, index: usize, file: &Incoming, theme: &Theme, cx: &Context<Self>) -> Div {
        let amount = match file.size {
            Some(size) => format!("{} / {}", format::bytes(file.received), format::bytes(size)),
            None => format::bytes(file.received),
        };
        let meta = if file.sender.is_empty() { amount } else { format!("{amount} · 来自 {}", file.sender) };
        let progress = file.size.map(|size| if size == 0 { 0. } else { (file.received as f32 / size as f32).min(1.) });
        let (tag, sender, name) = (tag.to_owned(), file.sender_id.clone(), file.name.clone());
        let (model, session) = (self.model.clone(), self.session);
        let cancel = quiet_button(("taildrop-receive", index), cx)
            .xsmall()
            .tooltip("取消接收")
            .accessibility_label("取消接收")
            .icon(Icon::new(AppIcon::Close))
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.cancel_taildrop_receiving(session, &tag, &sender, &name, cx)));
        transfer(AppIcon::TrayArrowDown, &file.name, meta, theme.muted_foreground, Some(progress.unwrap_or(0.)), [cancel.into_any_element()], theme)
    }

    fn file_row(&self, tag: &str, index: usize, file: &InboxFile, now: i64, theme: &Theme, cx: &Context<Self>) -> Div {
        let meta = [
            Some(format::bytes(file.size)),
            (!file.sender.is_empty()).then(|| format!("来自 {}", file.sender)),
            file.modified_at.map(|at| format::relative(now, at)),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let downloading = self.downloads.get(&file.name).map(|t| t.live.get().fraction().unwrap_or(0.));
        let actions: Vec<AnyElement> = if downloading.is_some() {
            vec![Spinner::new().color(theme.muted_foreground).with_size(px(13.)).into_any_element()]
        } else {
            let (model, session, tag, delete) = (self.model.clone(), self.session, tag.to_owned(), file.name.clone());
            let (save, open) = (file.name.clone(), file.name.clone());
            vec![
                quiet_button(("taildrop-open", index), cx)
                    .xsmall()
                    .tooltip("打开")
                    .accessibility_label("打开")
                    .icon(Icon::new(AppIcon::ExternalLink))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_file(&open, cx)))
                    .into_any_element(),
                quiet_button(("taildrop-save", index), cx)
                    .xsmall()
                    .tooltip("保存")
                    .accessibility_label("保存")
                    .icon(Icon::new(AppIcon::Save))
                    .on_click(cx.listener(move |this, _, _, cx| this.save_file(&save, cx)))
                    .into_any_element(),
                quiet_button(("taildrop-delete", index), cx)
                    .xsmall()
                    .tooltip("删除")
                    .accessibility_label("删除")
                    .icon(Icon::new(AppIcon::Delete))
                    .on_click(move |_, window, cx| confirm_delete(model.clone(), session, tag.clone(), vec![delete.clone()], window, cx))
                    .into_any_element(),
            ]
        };
        transfer(AppIcon::File, &file.name, meta, theme.muted_foreground, downloading, actions, theme)
    }
}

/// A file in Taildrop: its name over what is known of it, a bar while it moves, and its actions.
fn transfer(icon: AppIcon, name: &str, meta: String, meta_color: Hsla, progress: Option<f32>, actions: impl IntoIterator<Item = AnyElement>, theme: &Theme) -> Div {
    h_flex()
        .min_h(px(52.))
        .px_3()
        .py_2()
        .gap_2p5()
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(16.))))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().truncate().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(name.to_owned()))
                .child(div().truncate().text_size(px(11.5)).font_features(tabular()).text_color(meta_color).child(meta))
                .children(progress.map(|fraction| {
                    div()
                        .mt_1()
                        .h(px(3.))
                        .rounded_full()
                        .bg(theme.foreground.opacity(0.08))
                        .child(div().h_full().rounded_full().w(gpui_kit::relative(fraction.clamp(0., 1.))).bg(sky_color()))
                })),
        )
        .child(h_flex().flex_shrink_0().gap_0p5().children(actions))
}

fn sent_row(send: &OutgoingTransfer, file: &OutgoingFileProgress, theme: &Theme) -> Div {
    let (meta, color) = match &send.error {
        Some(error) if !file.done => (format!("发送失败：{error}"), bad_color()),
        _ if file.done => (format!("{} · 已发送", format::bytes(file.size)), theme.muted_foreground),
        _ => (format!("{} / {}", format::bytes(file.sent), format::bytes(file.size)), theme.muted_foreground),
    };
    let progress = (!send.finished && !file.done).then(|| if file.size == 0 { 0. } else { file.sent as f32 / file.size as f32 });
    transfer(AppIcon::FileArrowUp, &file.name, meta, color, progress, std::iter::empty(), theme)
}

/// Shows the login URL of endpoint `tag` of core session `session` as a QR code; closes once that
/// session no longer reports the URL.
fn open_login_code(model: Entity<Model>, session: Option<SessionId>, tag: String, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| LoginCode::new(model, session, tag, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let top = centered_top(window, view.read(cx).height.get() + DIALOG_CHROME);
        dialog.title("登录").w(px(QR_SIZE + 112.)).margin_top(top).entrance(DialogEntrance::FadeSlide).child(view.clone())
    });
}

struct LoginCode {
    model: Entity<Model>,
    session: Option<SessionId>,
    tag: String,
    /// The URL the code holds.
    url: String,
    code: Option<Rc<qrcodegen::QrCode>>,
    height: Rc<std::cell::Cell<f32>>,
}

impl LoginCode {
    fn new(model: Entity<Model>, session: Option<SessionId>, tag: String, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self { model, session, tag, url: String::new(), code: None, height: Rc::new(std::cell::Cell::new(QR_SIZE + 120.)) }
    }
}

impl Render for LoginCode {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = self.model.read(cx);
        let url = m.tailscale.endpoint(&self.tag).filter(|_| m.tailscale.session == self.session).map(|e| e.auth_url.clone()).unwrap_or_default();
        if url.is_empty() {
            window.defer(cx, |window, cx| window.close_dialog(cx));
            return div().into_any_element();
        }
        if url != self.url {
            self.code = qrcodegen::QrCode::encode_text(&url, qrcodegen::QrCodeEcc::Medium).ok().map(Rc::new);
            self.url = url.clone();
        }
        let theme = cx.theme();
        let web = url.starts_with("https://") || url.starts_with("http://");
        let copy = {
            let url = url.clone();
            action_button("login-copy", cx).icon(Icon::new(AppIcon::Copy)).label("复制链接").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(url.clone())))
        };
        let open = web.then(|| {
            let url = url.clone();
            primary_button("login-open").icon(Icon::new(AppIcon::ExternalLink)).label("打开").on_click(move |_, _, cx| cx.open_url(&url))
        });
        v_flex()
            .relative()
            .items_center()
            .gap_3()
            .child(measure(self.height.clone()))
            .children(self.code.clone().map(|code| {
                div()
                    .p_2p5()
                    .rounded(px(TILE_RADIUS))
                    .bg(gpui_kit::white())
                    .border_1()
                    .border_color(recessed_border(theme))
                    .child(qr(code, QR_SIZE))
            }))
            .child(
                div()
                    .w_full()
                    .text_xs()
                    .text_center()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(url),
            )
            .child(h_flex().gap_2().child(copy).children(open))
            .into_any_element()
    }
}

/// Black modules on the white beneath, each a whole number of pixels so rows meet without seams.
fn qr(code: Rc<qrcodegen::QrCode>, side: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<gpui_kit::Pixels>, _, window, _| {
            let n = code.size();
            let width = f32::from(bounds.size.width);
            let cell = (width / n as f32).floor().max(1.);
            let inset = ((width - cell * n as f32) / 2.).floor();
            let (left, top) = ((f32::from(bounds.origin.x) + inset).round(), (f32::from(bounds.origin.y) + inset).round());
            for y in 0..n {
                let mut x = 0;
                while x < n {
                    if !code.get_module(x, y) {
                        x += 1;
                        continue;
                    }
                    let start = x;
                    while x < n && code.get_module(x, y) {
                        x += 1;
                    }
                    let origin = point(px(left + start as f32 * cell), px(top + y as f32 * cell));
                    window.paint_quad(fill(Bounds::new(origin, size(px((x - start) as f32 * cell), px(cell))), gpui_kit::black()));
                }
            }
        },
    )
    .size(px(side))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_backoff_doubles_up_to_a_minute() {
        let waits: Vec<u64> = (1..=8).map(|n| mark_backoff(n).as_secs()).collect();
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60]);
    }
}
