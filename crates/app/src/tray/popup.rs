//! The Windows tray menu: one transparent pop-up window at the pointer that holds the menu and,
//! on the side with room, the open submenu beside it. The rows are the macOS menu's. The header is
//! a card of the status and the running core's figures; the switches and the modes are rows of
//! controls that keep the menu open. A submenu opens while the pointer is on its row, or on a
//! click; it closes when the pointer reaches another row of the menu, or [`CLOSE_DELAY`] after
//! the pointer leaves the submenu or the window without coming back. The menu closes when it loses
//! activation, on a click outside the panels, on Esc with no submenu open, and after a row that
//! acts.

use std::time::Duration;

use app_state::core::Grade;
use app_state::tray::{self as spec, Action, Entry, Header, Item, Side, Submenu};
use gpui_kit::component::{ActiveTheme, Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, Div, DisplayId, Entity, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Role, ScrollHandle, Stateful, StatefulInteractiveElement, Styled, Subscription, Task, Toggled,
    Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, point, px, size,
};

use crate::assets::AppIcon;
use crate::model::Model;
use crate::view::widgets::{Segmented, TactileSwitch, amber_color, tabular};

/// The menu's width.
const WIDTH: f32 = 320.;
/// A submenu's width, and the height past which it scrolls.
const SUBMENU_WIDTH: f32 = 260.;
const SUBMENU_HEIGHT: f32 = 400.;
/// The transparent band around the panels that holds their shadows.
const MARGIN: f32 = 12.;
const BORDER: f32 = 1.;
const RADIUS: f32 = 8.;
/// Around the rows, inside the border.
const PADDING: f32 = 4.;
const ROW: f32 = 30.;
/// The modes, whose control is taller than a row's text.
const CHOICE_ROW: f32 = 36.;
const SEPARATOR: f32 = 9.;
/// The header's status line, and the figures under it.
const STATUS: f32 = 36.;
const FIGURES: f32 = 54.;
/// A row's icon, and the column it sits in.
const ICON: f32 = 16.;
const TEXT_SIZE: f32 = 13.;
/// The trailing text: values, counts, delays.
const VALUE_SIZE: f32 = 12.;
/// How long a submenu stays open after the pointer leaves it or the window.
const CLOSE_DELAY: Duration = Duration::from_millis(180);

/// Opens the menu for a click at `pointer`, in physical pixels; `None` if the window could not
/// be created.
pub fn open(model: Entity<Model>, pointer: (i32, i32), cx: &mut App) -> Option<AnyWindowHandle> {
    let anchor = Anchor::at(pointer);
    let m = model.read(cx);
    let entries = m.tray_menu(m.traffic().as_ref());
    let layout = anchor.layout(&entries);
    let window = layout.window;
    let bounds = Bounds::new(point(px(window.x), px(window.y)), size(px(window.width), px(window.height)));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(DisplayId::new(anchor.monitor as u64)),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let opened = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Popup::new(model, entries, anchor, layout, window, cx)));
    let (handle, _) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            tracing::error!(%error, "tray menu window");
            return None;
        }
    };
    crate::view::fonts::configure_window(handle, cx);
    let _ = handle.update(cx, |_, window, cx| {
        // The root under every window paints the theme's background; here only the panels show.
        if let Some(Some(root)) = window.root::<gpui_kit::base::Root>() {
            root.update(cx, |root, _| root.style().background = Some(gpui_kit::transparent_black().into()));
        }
        window.activate_window();
    });
    Some(handle)
}

/// Where the menu opens: the click, and the work area and scale of the monitor it was on.
#[derive(Clone, Copy)]
struct Anchor {
    /// Logical pixels.
    pointer: (f32, f32),
    monitor: isize,
    /// The work area, in logical pixels.
    area: spec::Rect,
    scale: f32,
}

impl Anchor {
    fn at(pointer: (i32, i32)) -> Self {
        let (monitor, area, scale) = win::monitor(pointer);
        let logical = |length: f32| length / scale;
        Anchor {
            pointer: (logical(pointer.0 as f32), logical(pointer.1 as f32)),
            monitor,
            area: spec::Rect { x: logical(area.x), y: logical(area.y), width: logical(area.width), height: logical(area.height) },
            scale,
        }
    }

    /// The window for the menu over `entries` and its tallest submenu.
    fn layout(&self, entries: &[Entry]) -> spec::Cascade {
        spec::cascade(self.pointer, (WIDTH, rows_height(entries)), (SUBMENU_WIDTH, tallest_submenu(entries)), MARGIN, self.area)
    }

    /// `rect` in physical pixels.
    fn physical(&self, rect: spec::Rect) -> (i32, i32, i32, i32) {
        let physical = |length: f32| (length * self.scale).round() as i32;
        (physical(rect.x), physical(rect.y), physical(rect.width), physical(rect.height))
    }
}

fn entry_height(entry: &Entry) -> f32 {
    match entry {
        Entry::Separator => SEPARATOR,
        Entry::Header(header) => STATUS + if header.stats.is_some() { FIGURES } else { 0. },
        Entry::Choice(_) => CHOICE_ROW,
        Entry::Item(_) | Entry::Switch(_) | Entry::Submenu(_) => ROW,
    }
}

/// A panel's height for all of `entries`.
fn rows_height(entries: &[Entry]) -> f32 {
    entries.iter().map(entry_height).sum::<f32>() + 2. * (PADDING + BORDER)
}

fn submenu_height(submenu: &Submenu) -> f32 {
    rows_height(&submenu.entries).min(SUBMENU_HEIGHT)
}

/// The height of the tallest submenu among `entries`; the window keeps room for it.
fn tallest_submenu(entries: &[Entry]) -> f32 {
    entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Submenu(submenu) => Some(submenu_height(submenu)),
            _ => None,
        })
        .fold(0., f32::max)
}

type Key = (String, Option<spec::Icon>);

fn key(submenu: &Submenu) -> Key {
    (submenu.label.clone(), submenu.icon)
}

/// The position among `entries` of the enabled submenu with this label and icon.
fn find(entries: &[Entry], (label, icon): &Key) -> Option<usize> {
    entries.iter().position(|entry| matches!(entry, Entry::Submenu(submenu) if submenu.enabled && submenu.label == *label && submenu.icon == *icon))
}

/// Picking a node or a profile, copying, closing connections and the window rows close the menu;
/// a speed test keeps it open to show the delays as they arrive.
fn closes(action: &Action) -> bool {
    !matches!(action, Action::UrlTest { .. })
}

/// Runs `action`, and closes the menu after one that [`closes`] it, or after a row without one.
fn act(model: &Entity<Model>, action: Option<Action>, window: &mut Window, cx: &mut App) {
    let close = action.as_ref().is_none_or(closes);
    if let Some(action) = action {
        super::perform(action, model.clone(), cx);
    }
    if close {
        window.remove_window();
    }
}

/// Focus handles for `count` rows, kept across renders.
fn handles(handles: &mut Vec<FocusHandle>, count: usize, cx: &mut App) {
    handles.truncate(count);
    while handles.len() < count {
        handles.push(cx.focus_handle().tab_stop(true));
    }
}

struct Popup {
    model: Entity<Model>,
    entries: Vec<Entry>,
    /// The open submenu, by its label and icon.
    open: Option<Key>,
    anchor: Anchor,
    layout: spec::Cascade,
    /// The window's client area, in physical pixels.
    frame: (i32, i32, i32, i32),
    hwnd: isize,
    focus: FocusHandle,
    rows: Vec<FocusHandle>,
    submenu_rows: Vec<FocusHandle>,
    scroll: ScrollHandle,
    submenu_scroll: ScrollHandle,
    /// The pointer is on the open submenu's row, or on the submenu.
    on_parent: bool,
    on_submenu: bool,
    closing: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
    /// Takes the rows again on every traffic sample, which the header and the connection count show.
    _samples: Task<()>,
}

impl Popup {
    fn new(model: Entity<Model>, entries: Vec<Entry>, anchor: Anchor, layout: spec::Cascade, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = cx.observe(&model, |this: &mut Self, _, cx| this.reload_rows(cx));
        let mut metrics = model.read(cx).metrics.clone();
        let samples = cx.spawn(async move |this, cx| {
            while metrics.changed().await.is_ok() {
                if this.update(cx, |this, cx| this.reload_rows(cx)).is_err() {
                    return;
                }
            }
        });
        let activation = cx.observe_window_activation(window, |_, window, _| {
            if !window.is_window_active() {
                window.remove_window();
            }
        });
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let popup = Popup {
            model,
            entries,
            open: None,
            anchor,
            layout,
            frame: anchor.physical(layout.window),
            hwnd: win::hwnd(window),
            focus,
            rows: Vec::new(),
            submenu_rows: Vec::new(),
            scroll: ScrollHandle::new(),
            submenu_scroll: ScrollHandle::new(),
            on_parent: false,
            on_submenu: false,
            closing: None,
            _subscriptions: [rows, activation],
            _samples: samples,
        };
        // The window loses its frame, then goes where the menu is exactly beside the pointer:
        // GPUI places a window without a title bar by half its frame off.
        let (hwnd, frame) = (popup.hwnd, popup.frame);
        cx.spawn(async move |_, _| {
            win::frameless(hwnd);
            win::place(hwnd, frame);
        })
        .detach();
        popup
    }

    /// Takes the rows from the model, closing an open submenu that is gone.
    fn reload_rows(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        self.entries = m.tray_menu(m.traffic().as_ref());
        if self.open.as_ref().is_some_and(|open| find(&self.entries, open).is_none()) {
            self.close_submenu(cx);
        }
        self.fit(cx);
        cx.notify();
    }

    /// Resizes the window to the rows, keeping the menu beside the pointer.
    fn fit(&mut self, cx: &mut Context<Self>) {
        self.layout = self.anchor.layout(&self.entries);
        let frame = self.anchor.physical(self.layout.window);
        if frame != self.frame {
            self.frame = frame;
            self.place(cx);
        }
    }

    fn place(&self, cx: &mut Context<Self>) {
        let (hwnd, frame) = (self.hwnd, self.frame);
        // Outside any update: moving the window sends it messages that GPUI handles.
        cx.spawn(async move |_, _| win::place(hwnd, frame)).detach();
    }

    fn open_submenu(&mut self, key: Key, cx: &mut Context<Self>) {
        self.closing = None;
        if self.open.as_ref() != Some(&key) {
            self.open = Some(key);
            self.on_submenu = false;
            self.submenu_rows.clear();
            self.submenu_scroll.set_offset(point(px(0.), px(0.)));
        }
        cx.notify();
    }

    fn close_submenu(&mut self, cx: &mut Context<Self>) {
        self.closing = None;
        if self.open.take().is_some() {
            self.on_parent = false;
            self.on_submenu = false;
            cx.notify();
        }
    }

    /// Closes the submenu after [`CLOSE_DELAY`] unless the pointer is back on it or its row.
    fn schedule_close(&mut self, cx: &mut Context<Self>) {
        if self.open.is_none() {
            return;
        }
        self.closing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLOSE_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.closing = None;
                if !this.on_parent && !this.on_submenu {
                    this.close_submenu(cx);
                }
            });
        }));
    }

    /// Closes the submenu from the keyboard; focus inside it moves to its row.
    fn close_submenu_to_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.open.as_ref().and_then(|open| find(&self.entries, open));
        if self.submenu_rows.iter().any(|row| row.is_focused(window))
            && let Some(row) = parent.and_then(|index| self.rows.get(index))
        {
            window.focus(row, cx);
        }
        self.close_submenu(cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" if self.open.is_some() => self.close_submenu_to_parent(window, cx),
            "escape" => window.remove_window(),
            "left" if self.open.is_some() => self.close_submenu_to_parent(window, cx),
            "down" => window.focus_next(cx),
            "up" => window.focus_prev(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for Popup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        handles(&mut self.rows, self.entries.len(), cx);
        let content = self.layout.window.height - 2. * MARGIN;
        let (left, top) = self.layout.menu;
        let rows: Vec<AnyElement> = self.entries.iter().enumerate().map(|(index, entry)| self.row(index, entry, &theme, cx)).collect();
        let menu = panel("tray-menu", &theme)
            .role(Role::Menu)
            .aria_label("gpui-box")
            .left(px(left))
            .top(px(top))
            .w(px(WIDTH))
            .h(px(rows_height(&self.entries).min(content)))
            .child(v_flex().id("tray-rows").size_full().p(px(PADDING)).overflow_y_scroll().track_scroll(&self.scroll).children(rows));
        let mut submenu = None;
        if let Some(index) = self.open.as_ref().and_then(|open| find(&self.entries, open))
            && let Entry::Submenu(open) = &self.entries[index]
        {
            handles(&mut self.submenu_rows, open.entries.len(), cx);
            let height = submenu_height(open).min(content);
            let preceding: f32 = self.entries[..index].iter().map(entry_height).sum();
            // Level with its row, inside the band the panels share.
            let row_top = top + BORDER + PADDING + preceding + f32::from(self.scroll.offset().y);
            let y = row_top.min(MARGIN + content - height).max(MARGIN);
            let x = match self.layout.side {
                Side::Right => left + WIDTH,
                Side::Left => left - SUBMENU_WIDTH,
            };
            submenu = Some(self.submenu(open, &theme, cx).left(px(x)).top(px(y)).w(px(SUBMENU_WIDTH)).h(px(height)));
        }
        div()
            .id("tray-window")
            .role(Role::Group)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .text_color(theme.popover_foreground)
            .text_size(px(TEXT_SIZE))
            .on_any_mouse_down(|_, window, _| window.remove_window())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.schedule_close(cx);
                }
            }))
            .child(menu)
            .children(submenu)
    }
}

/// A panel: rounded, bordered and shadowed, placed in the window; a click on it stays inside.
fn panel(id: &'static str, theme: &Theme) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .overflow_hidden()
        .rounded(px(RADIUS))
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_lg()
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
}

impl Popup {
    fn submenu(&self, submenu: &Submenu, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let model = &self.model;
        let rows: Vec<AnyElement> = submenu
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let focus = &self.submenu_rows[index];
                let row = match entry {
                    Entry::Separator => return separator(theme),
                    Entry::Item(item) => item_row(("tray-subrow", index), item, SUBMENU_WIDTH, model, theme),
                    Entry::Switch(item) => switch_row(("tray-subrow", index), item, model, theme),
                    Entry::Header(_) | Entry::Choice(_) | Entry::Submenu(_) => return div().into_any_element(),
                };
                row.track_focus(focus).into_any_element()
            })
            .collect();
        panel("tray-submenu", theme)
            .role(Role::Menu)
            .aria_label(submenu.label.clone())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                this.on_submenu = *hovered;
                if *hovered {
                    this.closing = None;
                } else {
                    this.schedule_close(cx);
                }
            }))
            .child(v_flex().id("tray-subrows").size_full().p(px(PADDING)).overflow_y_scroll().track_scroll(&self.submenu_scroll).children(rows))
    }

    fn row(&self, index: usize, entry: &Entry, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let model = &self.model;
        let focus = &self.rows[index];
        let row = match entry {
            Entry::Separator => return separator(theme),
            Entry::Submenu(submenu) if submenu.enabled => return self.parent_row(index, submenu, theme, cx),
            Entry::Header(header) => header_card(header, model, theme),
            Entry::Item(item) => item_row(("tray-row", index), item, WIDTH, model, theme),
            Entry::Switch(item) => switch_row(("tray-row", index), item, model, theme),
            Entry::Submenu(submenu) => submenu_row(index, submenu, false, theme),
            Entry::Choice(choice) => {
                let model = model.clone();
                let actions: Vec<Action> = choice.options.iter().map(|(_, action)| action.clone()).collect();
                let control = Segmented::new(("tray-choice", index), choice.options.iter().map(|(label, _)| label.clone()), choice.selected.unwrap_or(0), move |option, _, cx| {
                    if let Some(action) = actions.get(*option) {
                        super::perform(action.clone(), model.clone(), cx);
                    }
                });
                h_flex()
                    .id(("tray-row", index))
                    .h(px(CHOICE_ROW))
                    .flex_shrink_0()
                    .px_2()
                    .gap_2p5()
                    .child(icon_slot(choice.icon.map(row_icon), true, theme))
                    .child(label(&choice.label))
                    .child(control)
            }
        };
        // Reaching any other row closes the submenu at once.
        row.track_focus(focus)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered {
                    this.close_submenu(cx);
                }
            }))
            .into_any_element()
    }

    /// A submenu's row: the pointer on it, a click, → or Enter opens the submenu.
    fn parent_row(&self, index: usize, submenu: &Submenu, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let key = key(submenu);
        let open = self.open.as_ref() == Some(&key);
        let (on_hover, on_click, on_key) = (key.clone(), key.clone(), key.clone());
        submenu_row(index, submenu, open, theme)
            .track_focus(&self.rows[index])
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.on_parent = true;
                    this.open_submenu(on_hover.clone(), cx);
                } else if this.open.as_ref() == Some(&on_hover) {
                    this.on_parent = false;
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.open_submenu(on_click.clone(), cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "right" {
                    this.open_submenu(on_key.clone(), cx);
                    cx.stop_propagation();
                }
            }))
            .into_any_element()
    }
}

fn hover(theme: &Theme) -> Hsla {
    theme.foreground.opacity(0.07)
}

/// A clickable row: hover and press tints while `enabled`, muted text otherwise; the hover tint
/// also while focused from the keyboard.
fn row_base(id: impl Into<gpui_kit::ElementId>, label: &str, enabled: bool, theme: &Theme) -> Stateful<Div> {
    let (hovered, pressed) = (hover(theme), theme.foreground.opacity(0.11));
    h_flex()
        .id(id)
        .aria_label(label.to_owned())
        .h(px(ROW))
        .flex_shrink_0()
        .px_2()
        .gap_2p5()
        .rounded(px(4.))
        .focus_visible(move |s| s.bg(hovered))
        .when(enabled, |row| row.hover(move |s| s.bg(hovered)).active(move |s| s.bg(pressed)))
        .when(!enabled, |row| row.text_color(theme.muted_foreground))
}

fn label(text: &str) -> impl IntoElement {
    div().flex_1().min_w_0().truncate().child(text.to_owned())
}

/// The icon column: the row's icon, a check, or nothing.
fn icon_slot(icon: Option<Icon>, enabled: bool, theme: &Theme) -> impl IntoElement {
    div()
        .w(px(ICON))
        .flex_shrink_0()
        .flex()
        .justify_center()
        .text_color(theme.muted_foreground)
        .when(!enabled, |slot| slot.opacity(0.4))
        .children(icon.map(|icon| icon.size(px(ICON))))
}

fn row_icon(icon: spec::Icon) -> Icon {
    let icon_view = Icon::default().path(super::icon_path(icon));
    // The speed test is orange, as in the macOS menu.
    if icon == spec::Icon::UrlTest { icon_view.text_color(amber_color()) } else { icon_view }
}

/// Trailing text, at most under half the panel's `width`.
fn value_text(value: &str, width: f32, enabled: bool, theme: &Theme) -> impl IntoElement {
    div()
        .max_w(px(width * 0.45))
        .flex_shrink_0()
        .truncate()
        .text_size(px(VALUE_SIZE))
        .text_color(if enabled { theme.muted_foreground } else { theme.muted_foreground.opacity(0.6) })
        .child(value.to_owned())
}

fn separator(theme: &Theme) -> AnyElement {
    div().h(px(SEPARATOR)).flex_shrink_0().flex().items_center().px_1().child(div().h(px(1.)).w_full().bg(crate::view::widgets::hairline(theme))).into_any_element()
}

/// A submenu's row: the icon, the label, the current choice and a chevron; tinted while `open`.
fn submenu_row(index: usize, submenu: &Submenu, open: bool, theme: &Theme) -> Stateful<Div> {
    let trailing = submenu.value.as_ref().map(|value| value_text(value, WIDTH, submenu.enabled, theme));
    let hovered = hover(theme);
    row_base(("tray-row", index), &submenu.label, submenu.enabled, theme)
        .role(Role::MenuItem)
        .aria_expanded(open)
        .when(open, |row| row.bg(hovered))
        .child(icon_slot(submenu.icon.map(row_icon), submenu.enabled, theme))
        .child(label(&submenu.label))
        .children(trailing)
        .child(
            div()
                .flex_shrink_0()
                .text_color(theme.muted_foreground)
                .when(!submenu.enabled, |slot| slot.opacity(0.4))
                .child(Icon::new(AppIcon::CaretRight).size(px(13.))),
        )
}

/// An item: the icon or check, the label, and a delay or count at the trailing edge.
fn item_row(id: impl Into<gpui_kit::ElementId>, item: &Item, width: f32, model: &Entity<Model>, theme: &Theme) -> Stateful<Div> {
    let checked = item.checked == Some(true);
    let icon = match (item.icon, checked) {
        (Some(icon), _) => Some(row_icon(icon)),
        (None, true) => Some(Icon::new(AppIcon::Check).text_color(if item.enabled { theme.foreground } else { theme.muted_foreground })),
        (None, false) => None,
    };
    let trailing = match (item.delay, &item.badge) {
        (Some(delay), _) => {
            let color = match Grade::of_delay(delay) {
                Grade::Good => theme.success,
                Grade::Fair => theme.warning,
                Grade::Bad => theme.danger,
            };
            let color = if item.enabled { color } else { color.opacity(0.6) };
            Some(div().flex_shrink_0().text_size(px(VALUE_SIZE)).font_features(tabular()).text_color(color).child(app_state::format::delay(delay)).into_any_element())
        }
        (None, Some(badge)) => Some(value_text(badge, width, item.enabled, theme).into_any_element()),
        (None, None) => None,
    };
    let (model, action) = (model.clone(), item.action.clone());
    row_base(id, &item.label, item.enabled, theme)
        .map(|row| match item.checked {
            Some(checked) => row.role(Role::MenuItemCheckBox).aria_toggled(if checked { Toggled::True } else { Toggled::False }),
            None => row.role(Role::MenuItem),
        })
        .child(icon_slot(icon, item.enabled, theme))
        .child(label(&item.label))
        .children(trailing)
        .when(item.enabled, |row| row.on_click(move |_, window, cx| act(&model, action.clone(), window, cx)))
}

/// A switch: the icon, the label and the switch; clicking anywhere on the row flips it and the
/// menu stays open.
fn switch_row(id: (&'static str, usize), item: &Item, model: &Entity<Model>, theme: &Theme) -> Stateful<Div> {
    let on = item.checked == Some(true);
    let (model, action) = (model.clone(), item.action.clone());
    row_base(id, &item.label, item.enabled, theme)
        .role(Role::MenuItemCheckBox)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .child(icon_slot(item.icon.map(row_icon), item.enabled, theme))
        .child(label(&item.label))
        .child(TactileSwitch::new(("tray-switch", id.1)).checked(on).small().tab_stop(false).disabled(!item.enabled).accessibility_label(item.label.clone()))
        .when_some(action.filter(|_| item.enabled), |row, action| {
            row.on_click(move |_, _, cx| super::perform(action.clone(), model.clone(), cx))
        })
}

fn health_color(health: app_state::helper::Health, theme: &Theme) -> Hsla {
    use app_state::helper::Health;
    match health {
        Health::Running => theme.success,
        Health::Failed => theme.danger,
        Health::Idle => theme.muted_foreground.opacity(0.5),
    }
}

/// The dot and the status, the version at the right; under them, while a core runs, the rates,
/// connections and memory in a rounded box, each a symbol and value over a label. Clicking it
/// closes the menu and runs the header's action.
fn header_card(header: &Header, model: &Entity<Model>, theme: &Theme) -> Stateful<Div> {
    let status = h_flex()
        .h(px(STATUS))
        .px_2()
        .gap_2p5()
        .child(div().w(px(ICON)).flex_shrink_0().flex().justify_center().child(div().size(px(8.)).rounded_full().bg(health_color(header.health, theme))))
        .child(div().flex_1().min_w_0().truncate().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(header.status.clone()))
        .children(header.version.clone().map(|version| {
            div().flex_shrink_0().text_size(px(11.)).font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(version)
        }));
    let figures = header.stats.as_ref().map(|stats| {
        h_flex()
            .mx_1()
            .mb(px(6.))
            .h(px(FIGURES - 6.))
            .px_2p5()
            .gap_1p5()
            .rounded(px(6.))
            .bg(theme.foreground.opacity(0.05))
            .children(stats.iter().map(|(stat, value)| figure(*stat, value, theme)))
    });
    let (model, action) = (model.clone(), header.action.clone());
    let hovered = hover(theme);
    v_flex()
        .id("tray-header")
        .role(Role::MenuItem)
        .aria_label(header.status.clone())
        .flex_shrink_0()
        .rounded(px(4.))
        .hover(move |s| s.bg(hovered))
        .focus_visible(move |s| s.bg(hovered))
        .child(status)
        .children(figures)
        .on_click(move |_, window, cx| act(&model, Some(action.clone()), window, cx))
}

/// One figure: its symbol and value over its label. The columns share the width evenly.
fn figure(stat: spec::Stat, value: &str, theme: &Theme) -> impl IntoElement {
    let icon = match stat {
        spec::Stat::Upload => Icon::new(AppIcon::Upload),
        spec::Stat::Download => Icon::new(AppIcon::Download),
        spec::Stat::Connections => Icon::new(AppIcon::Network),
        spec::Stat::Memory => Icon::new(AppIcon::Cpu),
    };
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(
            h_flex()
                .gap_1()
                .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(icon.size(px(12.))))
                .child(div().min_w_0().truncate().text_size(px(VALUE_SIZE)).font_weight(FontWeight::SEMIBOLD).font_features(tabular()).child(value.to_owned())),
        )
        .child(div().text_size(px(10.)).text_color(theme.muted_foreground).child(stat.label()))
}

mod win {
    //! The monitor under the pointer, and the window's frame.

    use std::mem::{size_of, zeroed};

    use app_state::tray::Rect;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetClientRect, GetWindowLongPtrW, GetWindowRect, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SetWindowLongPtrW, SetWindowPos, WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_POPUP, WS_THICKFRAME,
    };

    /// The monitor nearest `pointer`: its handle, work area and scale.
    pub fn monitor(pointer: (i32, i32)) -> (isize, Rect, f32) {
        let monitor = unsafe { MonitorFromPoint(POINT { x: pointer.0, y: pointer.1 }, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..unsafe { zeroed() } };
        unsafe { GetMonitorInfoW(monitor, &mut info) };
        let work = info.rcWork;
        let area = Rect { x: work.left as f32, y: work.top as f32, width: (work.right - work.left) as f32, height: (work.bottom - work.top) as f32 };
        let (mut dpi, mut unused) = (96u32, 96u32);
        if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused) } < 0 {
            dpi = 96;
        }
        (monitor as isize, area, dpi as f32 / 96.)
    }

    pub fn hwnd(window: &gpui_kit::Window) -> isize {
        match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        }
    }

    /// Makes the window a pop-up without a frame, a border or rounded corners: its client area is
    /// the whole window, and only what GPUI draws shows.
    pub fn frameless(hwnd: isize) {
        let hwnd = hwnd as HWND;
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let style = (style & !(WS_CAPTION | WS_THICKFRAME | WS_BORDER | WS_DLGFRAME)) | WS_POPUP;
            SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
            SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let color = DWMWA_COLOR_NONE;
            DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR as u32, (&raw const color).cast(), size_of_val(&color) as u32);
            let corners = DWMWCP_DONOTROUND;
            DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&raw const corners).cast(), size_of_val(&corners) as u32);
        }
    }

    /// Moves and sizes the window so that its client area is `(x, y, width, height)`, in physical
    /// pixels.
    pub fn place(hwnd: isize, (x, y, width, height): (i32, i32, i32, i32)) {
        let hwnd = hwnd as HWND;
        let (mut frame, mut client, mut origin): (RECT, RECT, POINT) = unsafe { (zeroed(), zeroed(), zeroed()) };
        unsafe {
            GetWindowRect(hwnd, &mut frame);
            GetClientRect(hwnd, &mut client);
            ClientToScreen(hwnd, &mut origin);
        }
        let extra_width = (frame.right - frame.left) - (client.right - client.left);
        let extra_height = (frame.bottom - frame.top) - (client.bottom - client.top);
        let (left, top) = (origin.x - frame.left, origin.y - frame.top);
        unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x - left, y - top, width + extra_width, height + extra_height, SWP_NOZORDER | SWP_NOACTIVATE) };
    }
}
