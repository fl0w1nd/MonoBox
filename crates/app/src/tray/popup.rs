use std::rc::Rc;
use std::time::Duration;

use app_state::tray::{self as spec, Action, Entry, Header, Item, Side, Submenu};
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, Div, DisplayId, Entity, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Role, ScrollHandle, Stateful, StatefulInteractiveElement, Styled, Subscription, Task, Toggled,
    Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, point, px, size,
};

use crate::assets::AppIcon;
use crate::model::Model;
use crate::view::widgets::{CHIP_RADIUS, Segmented, TactileSwitch, focus_ring, tabular};

const WIDTH: f32 = 320.;
const SUBMENU_WIDTH: f32 = 260.;
const SUBMENU_HEIGHT: f32 = 400.;
const MARGIN: f32 = 12.;
const BORDER: f32 = 1.;
const RADIUS: f32 = 8.;
const PADDING: f32 = 4.;
const ROW: f32 = 30.;
const CHOICE_ROW: f32 = 36.;
const SEPARATOR: f32 = 9.;
const STATUS: f32 = 36.;
const FIGURES: f32 = 54.;
const FIGURES_GAP: f32 = 6.;
const ICON: f32 = 16.;
const TEXT_SIZE: f32 = 13.;
const VALUE_SIZE: f32 = 12.;
const CLOSE_DELAY: Duration = Duration::from_millis(180);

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
        if let Some(Some(root)) = window.root::<gpui_kit::base::Root>() {
            root.update(cx, |root, _| root.style().background = Some(gpui_kit::transparent_black().into()));
        }
        window.activate_window();
    });
    Some(handle)
}

#[derive(Clone, Copy)]
struct Anchor {
    pointer: (f32, f32),
    monitor: isize,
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

    fn layout(&self, entries: &[Entry]) -> spec::Cascade {
        let depth = submenu_depth(entries).max(1) as f32;
        spec::cascade(self.pointer, (WIDTH, rows_height(entries, self.scale)), (depth * SUBMENU_WIDTH, tallest_submenu(entries, self.scale)), MARGIN, self.area)
    }

    fn physical(&self, rect: spec::Rect) -> (i32, i32, i32, i32) {
        let physical = |length: f32| (length * self.scale).round() as i32;
        (physical(rect.x), physical(rect.y), physical(rect.width), physical(rect.height))
    }
}

// GPUI snaps explicit lengths to device pixels before layout, with ties toward zero.
fn snap(length: f32, scale: f32) -> f32 {
    ((length * scale) - 0.5).ceil() / scale
}

fn entry_height(entry: &Entry, scale: f32) -> f32 {
    match entry {
        Entry::Separator => snap(SEPARATOR, scale),
        Entry::Header(header) => {
            snap(STATUS, scale) + if header.stats.is_some() { snap(FIGURES - FIGURES_GAP, scale) + snap(FIGURES_GAP, scale) } else { 0. }
        }
        Entry::Choice(_) => snap(CHOICE_ROW, scale),
        Entry::Item(_) | Entry::Switch(_) | Entry::Submenu(_) => snap(ROW, scale),
    }
}

fn rows_height(entries: &[Entry], scale: f32) -> f32 {
    entries.iter().map(|entry| entry_height(entry, scale)).sum::<f32>() + 2. * (snap(PADDING, scale) + snap(BORDER, scale))
}

fn submenu_height(submenu: &Submenu, scale: f32) -> f32 {
    rows_height(&submenu.entries, scale).min(snap(SUBMENU_HEIGHT, scale))
}

fn reveal(entries: &[Entry], index: usize, height: f32, offset: f32, margin: f32, scale: f32) -> f32 {
    let top = snap(PADDING, scale) + entries[..index].iter().map(|entry| entry_height(entry, scale)).sum::<f32>();
    let bottom = top + entry_height(&entries[index], scale);
    let viewport = snap(height, scale) - 2. * snap(BORDER, scale);
    offset.min(top - margin).max(bottom + margin - viewport)
}

fn checked(entries: &[Entry]) -> Option<usize> {
    entries.iter().position(|entry| matches!(entry, Entry::Item(item) if item.checked == Some(true)))
}

fn submenu_depth(entries: &[Entry]) -> usize {
    entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Submenu(submenu) => Some(1 + submenu_depth(&submenu.entries)),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

fn tallest_submenu(entries: &[Entry], scale: f32) -> f32 {
    entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Submenu(submenu) => Some(submenu_height(submenu, scale).max(tallest_submenu(&submenu.entries, scale))),
            _ => None,
        })
        .fold(0., f32::max)
}

type Key = (String, Option<spec::Icon>);

fn key(submenu: &Submenu) -> Key {
    (submenu.label.clone(), submenu.icon)
}

fn find(entries: &[Entry], (label, icon): &Key) -> Option<usize> {
    entries.iter().position(|entry| matches!(entry, Entry::Submenu(submenu) if submenu.enabled && submenu.label == *label && submenu.icon == *icon))
}

fn closes(action: &Action) -> bool {
    !matches!(action, Action::UrlTest { .. })
}

fn act(model: &Entity<Model>, action: Option<Action>, window: &mut Window, cx: &mut App) {
    let close = action.as_ref().is_none_or(closes);
    if let Some(action) = action {
        super::perform(action, model.clone(), cx);
    }
    if close {
        window.remove_window();
    }
}

fn handles(handles: &mut Vec<FocusHandle>, count: usize, cx: &mut App) {
    handles.truncate(count);
    while handles.len() < count {
        handles.push(cx.focus_handle().tab_stop(true));
    }
}

struct SubmenuState {
    key: Key,
    rows: Vec<FocusHandle>,
    scroll: ScrollHandle,
    parent_hovered: bool,
    panel_hovered: bool,
}

struct Popup {
    model: Entity<Model>,
    entries: Vec<Entry>,
    open: Vec<SubmenuState>,
    anchor: Anchor,
    layout: spec::Cascade,
    frame: (i32, i32, i32, i32),
    hwnd: isize,
    focus: FocusHandle,
    rows: Vec<FocusHandle>,
    scroll: ScrollHandle,
    revealed: Option<FocusHandle>,
    closing: Option<Task<()>>,
    theme: Rc<Theme>,
    _subscriptions: [Subscription; 2],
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
        let dark = app_state::tray::taskbar_dark().unwrap_or_else(|error| {
            tracing::warn!(%error, "reading the taskbar color mode");
            true
        });
        let popup = Popup {
            model,
            entries,
            open: Vec::new(),
            anchor,
            layout,
            frame: anchor.physical(layout.window),
            hwnd: win::hwnd(window),
            focus,
            rows: Vec::new(),
            scroll: ScrollHandle::new(),
            revealed: None,
            closing: None,
            theme: Rc::new(crate::view::themed(dark, cx)),
            _subscriptions: [rows, activation],
            _samples: samples,
        };
        let (hwnd, frame) = (popup.hwnd, popup.frame);
        cx.spawn(async move |_, _| {
            win::frameless(hwnd);
            win::place(hwnd, frame);
        })
        .detach();
        popup
    }

    fn reload_rows(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        self.entries = m.tray_menu(m.traffic().as_ref());
        let mut entries = self.entries.as_slice();
        let mut valid = 0;
        for state in &self.open {
            let Some(index) = find(entries, &state.key) else { break };
            let Entry::Submenu(submenu) = &entries[index] else { break };
            entries = &submenu.entries;
            valid += 1;
        }
        if valid < self.open.len() {
            self.close_from(valid, cx);
        }
        self.fit(cx);
        cx.notify();
    }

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
        // SetWindowPos delivers move and resize messages to GPUI synchronously.
        cx.spawn(async move |_, _| win::place(hwnd, frame)).detach();
    }

    fn submenu_at(&self, level: usize) -> Option<&Submenu> {
        let mut entries = self.entries.as_slice();
        let mut current = None;
        for state in self.open.iter().take(level + 1) {
            let index = find(entries, &state.key)?;
            let Entry::Submenu(submenu) = &entries[index] else { return None };
            current = Some(submenu);
            entries = &submenu.entries;
        }
        current
    }

    fn parent_entries(&self, level: usize) -> Option<&[Entry]> {
        if level == 0 {
            Some(&self.entries)
        } else {
            self.submenu_at(level - 1).map(|submenu| submenu.entries.as_slice())
        }
    }

    fn open_submenu(&mut self, level: usize, key: Key, cx: &mut Context<Self>) {
        self.closing = None;
        if self.open.get(level).is_some_and(|state| state.key == key) {
            if self.open.len() > level + 1 {
                self.open.truncate(level + 1);
                cx.notify();
            }
            return;
        }
        self.open.truncate(level);
        let offset = self
            .parent_entries(level)
            .and_then(|entries| find(entries, &key).map(|index| &entries[index]))
            .and_then(|entry| match entry {
                Entry::Submenu(submenu) => checked(&submenu.entries).map(|index| {
                    reveal(&submenu.entries, index, self.submenu_panel_height(submenu), 0., snap(PADDING, self.anchor.scale), self.anchor.scale)
                }),
                _ => None,
            })
            .unwrap_or(0.);
        let scroll = ScrollHandle::new();
        scroll.set_offset(point(px(0.), px(-offset)));
        self.open.push(SubmenuState { key, rows: Vec::new(), scroll, parent_hovered: false, panel_hovered: false });
        cx.notify();
    }

    fn menu_panel_height(&self) -> f32 {
        rows_height(&self.entries, self.anchor.scale).min(self.layout.window.height - 2. * MARGIN)
    }

    fn submenu_panel_height(&self, submenu: &Submenu) -> f32 {
        submenu_height(submenu, self.anchor.scale).min(self.layout.window.height - 2. * MARGIN)
    }

    // GPUI changes focus without scrolling the focused element into view.
    fn reveal_focus(&mut self, window: &Window, cx: &App) {
        let keyboard = window.last_input_was_keyboard();
        let focused = |rows: &[FocusHandle]| rows.iter().position(|row| row.is_focused(window) || (keyboard && row.contains_focused(window, cx)));
        let target = match focused(&self.rows) {
            Some(index) => Some((self.rows[index].clone(), &self.scroll, &self.entries[..], index, self.menu_panel_height())),
            None => (0..self.open.len()).find_map(|level| {
                let submenu = self.submenu_at(level)?;
                let state = &self.open[level];
                // A reload can replace the entries before the next render refreshes the focus handles.
                let index = focused(&state.rows[..state.rows.len().min(submenu.entries.len())])?;
                Some((state.rows[index].clone(), &state.scroll, &submenu.entries[..], index, self.submenu_panel_height(submenu)))
            }),
        };
        let Some((row, scroll, entries, index, height)) = target else {
            self.revealed = None;
            return;
        };
        if self.revealed.as_ref() != Some(&row) {
            let offset = reveal(entries, index, height, -f32::from(scroll.offset().y), 0., self.anchor.scale);
            scroll.set_offset(point(px(0.), px(-offset)));
            self.revealed = Some(row);
        }
    }

    fn close_from(&mut self, level: usize, cx: &mut Context<Self>) {
        self.closing = None;
        if self.open.len() > level {
            self.open.truncate(level);
            cx.notify();
        }
    }

    fn schedule_close(&mut self, cx: &mut Context<Self>) {
        if self.open.is_empty() {
            return;
        }
        self.closing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLOSE_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.closing = None;
                let keep = this
                    .open
                    .iter()
                    .rposition(|state| state.parent_hovered || state.panel_hovered)
                    .map_or(0, |index| index + 1);
                if keep < this.open.len() {
                    this.open.truncate(keep);
                    cx.notify();
                }
            });
        }));
    }

    fn close_submenu_to_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.open.len().checked_sub(1) else { return };
        if self.open[last].rows.iter().any(|row| row.is_focused(window)) {
            let parent_index = self.parent_entries(last).and_then(|entries| find(entries, &self.open[last].key));
            let parent_rows = if last == 0 { &self.rows } else { &self.open[last - 1].rows };
            if let Some(row) = parent_index.and_then(|index| parent_rows.get(index)) {
                window.focus(row, cx);
            }
        }
        self.close_from(last, cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" if !self.open.is_empty() => self.close_submenu_to_parent(window, cx),
            "escape" => window.remove_window(),
            "left" if !self.open.is_empty() => self.close_submenu_to_parent(window, cx),
            "down" => window.focus_next(cx),
            "up" => window.focus_prev(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for Popup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.clone();
        handles(&mut self.rows, self.entries.len(), cx);
        let mut cursor = self.entries.as_slice();
        for state in &mut self.open {
            let Some(index) = find(cursor, &state.key) else { break };
            let Entry::Submenu(submenu) = &cursor[index] else { break };
            handles(&mut state.rows, submenu.entries.len(), cx);
            cursor = &submenu.entries;
        }
        self.reveal_focus(window, cx);
        let content = self.layout.window.height - 2. * MARGIN;
        let (left, top) = self.layout.menu;
        let rows: Vec<AnyElement> = self.entries.iter().enumerate().map(|(index, entry)| self.row(index, entry, &theme, cx)).collect();
        let menu = panel("tray-menu", &theme)
            .role(Role::Menu)
            .aria_label("MonoBox")
            .left(px(left))
            .top(px(top))
            .w(px(WIDTH))
            .h(px(self.menu_panel_height()))
            .child(v_flex().id("tray-rows").size_full().p(px(PADDING)).overflow_y_scroll().track_scroll(&self.scroll).children(rows));
        let mut submenus = Vec::with_capacity(self.open.len());
        let mut parent_entries = self.entries.as_slice();
        let mut parent_top = top;
        let mut parent_height = self.menu_panel_height();
        let mut parent_scroll = &self.scroll;
        let scale = self.anchor.scale;
        for (level, state) in self.open.iter().enumerate() {
            let Some(index) = find(parent_entries, &state.key) else { break };
            let Entry::Submenu(open) = &parent_entries[index] else { break };
            let height = self.submenu_panel_height(open);
            let preceding: f32 = parent_entries[..index].iter().map(|entry| entry_height(entry, scale)).sum();
            // GPUI clamps tracked scroll offsets during prepaint.
            let max = (rows_height(parent_entries, scale) - snap(parent_height, scale)).max(0.);
            let offset = f32::from(parent_scroll.offset().y).clamp(-max, 0.);
            let row_top = parent_top + snap(BORDER, scale) + snap(PADDING, scale) + preceding + offset;
            let y = row_top.min(MARGIN + content - height).max(MARGIN);
            let x = match self.layout.side {
                Side::Right => left + WIDTH + level as f32 * SUBMENU_WIDTH,
                Side::Left => left - (level + 1) as f32 * SUBMENU_WIDTH,
            };
            submenus.push(self.submenu(level, open, state, &theme, cx).left(px(x)).top(px(y)).w(px(SUBMENU_WIDTH)).h(px(height)));
            parent_entries = &open.entries;
            parent_top = y;
            parent_height = height;
            parent_scroll = &state.scroll;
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
            .children(submenus)
    }
}

fn panel(id: impl Into<gpui_kit::ElementId>, theme: &Theme) -> Stateful<Div> {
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
    fn submenu(&self, level: usize, submenu: &Submenu, state: &SubmenuState, theme: &Rc<Theme>, cx: &mut Context<Self>) -> Stateful<Div> {
        let model = &self.model;
        let row_offset = level * 100_000;
        let rows: Vec<AnyElement> = submenu
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let focus = &state.rows[index];
                let id = ("tray-subrow", row_offset + index);
                let row = match entry {
                    Entry::Separator => return separator(theme),
                    Entry::Submenu(child) if child.enabled => return self.parent_row(level + 1, id, focus, child, SUBMENU_WIDTH, theme, cx),
                    Entry::Submenu(child) => submenu_row(id, child, SUBMENU_WIDTH, false, theme),
                    Entry::Item(item) => item_row(id, item, SUBMENU_WIDTH, model, theme),
                    Entry::Switch(item) => switch_row(id, item, model, theme),
                    Entry::Header(_) | Entry::Choice(_) => return div().into_any_element(),
                };
                row.track_focus(focus)
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            this.close_from(level + 1, cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        panel(("tray-submenu", level), theme)
            .role(Role::Menu)
            .aria_label(submenu.label.clone())
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if let Some(state) = this.open.get_mut(level) {
                    state.panel_hovered = *hovered;
                }
                if *hovered {
                    this.closing = None;
                } else {
                    this.schedule_close(cx);
                }
            }))
            .child(v_flex().id(("tray-subrows", level)).size_full().p(px(PADDING)).overflow_y_scroll().track_scroll(&state.scroll).children(rows))
    }

    fn row(&self, index: usize, entry: &Entry, theme: &Rc<Theme>, cx: &mut Context<Self>) -> AnyElement {
        let model = &self.model;
        let focus = &self.rows[index];
        let id = ("tray-row", index);
        let row = match entry {
            Entry::Separator => return separator(theme),
            Entry::Submenu(submenu) if submenu.enabled => return self.parent_row(0, id, focus, submenu, WIDTH, theme, cx),
            Entry::Header(header) => header_card(header, model, theme),
            Entry::Item(item) => item_row(id, item, WIDTH, model, theme),
            Entry::Switch(item) => switch_row(id, item, model, theme),
            Entry::Submenu(submenu) => submenu_row(id, submenu, WIDTH, false, theme),
            Entry::Choice(choice) => {
                let model = model.clone();
                let actions: Vec<Action> = choice.options.iter().map(|(_, action)| action.clone()).collect();
                let control = Segmented::new(("tray-choice", index), choice.options.iter().map(|(label, _)| label.clone()), choice.selected.unwrap_or(0), move |option, _, cx| {
                    if let Some(action) = actions.get(*option) {
                        super::perform(action.clone(), model.clone(), cx);
                    }
                })
                .theme(theme.clone());
                h_flex()
                    .id(id)
                    .h(px(CHOICE_ROW))
                    .flex_shrink_0()
                    .px_2()
                    .gap_2p5()
                    .child(icon_slot(choice.icon.map(row_icon), true, theme))
                    .child(label(&choice.label))
                    .child(control)
            }
        };
        row.track_focus(&focus.clone().tab_stop(!matches!(entry, Entry::Choice(_))))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if *hovered {
                    this.close_from(0, cx);
                }
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn parent_row(&self, level: usize, id: (&'static str, usize), focus: &FocusHandle, submenu: &Submenu, width: f32, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let key = key(submenu);
        let open = self.open.get(level).is_some_and(|state| state.key == key);
        let (on_hover, on_click, on_key) = (key.clone(), key.clone(), key.clone());
        submenu_row(id, submenu, width, open, theme)
            .track_focus(focus)
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.open_submenu(level, on_hover.clone(), cx);
                    if let Some(state) = this.open.get_mut(level) {
                        state.parent_hovered = true;
                    }
                } else if let Some(state) = this.open.get_mut(level).filter(|state| state.key == on_hover) {
                    state.parent_hovered = false;
                    this.schedule_close(cx);
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.open_submenu(level, on_click.clone(), cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "right" {
                    this.open_submenu(level, on_key.clone(), cx);
                    cx.stop_propagation();
                }
            }))
            .into_any_element()
    }
}

fn hover(theme: &Theme) -> Hsla {
    theme.foreground.opacity(0.07)
}

fn row_base(id: impl Into<gpui_kit::ElementId>, label: &str, enabled: bool, theme: &Theme) -> Stateful<Div> {
    let (hovered, pressed, ring) = (hover(theme), theme.foreground.opacity(0.11), theme.ring);
    h_flex()
        .id(id)
        .aria_label(label.to_owned())
        .h(px(ROW))
        .flex_shrink_0()
        .px_2()
        .gap_2p5()
        .rounded(px(CHIP_RADIUS))
        .focus_visible(move |s| s.bg(hovered).shadow(focus_ring(ring)))
        .when(enabled, |row| row.hover(move |s| s.bg(hovered)).active(move |s| s.bg(pressed)))
        .when(!enabled, |row| row.text_color(theme.muted_foreground))
}

fn label(text: &str) -> impl IntoElement {
    div().flex_1().min_w_0().truncate().child(text.to_owned())
}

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

fn url_test_color() -> Hsla {
    gpui_kit::rgb(0xd97706).into()
}

fn row_icon(icon: spec::Icon) -> Icon {
    let icon_view = Icon::default().path(super::icon_path(icon));
    if icon == spec::Icon::UrlTest { icon_view.text_color(url_test_color()) } else { icon_view }
}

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

fn submenu_row(id: (&'static str, usize), submenu: &Submenu, width: f32, open: bool, theme: &Theme) -> Stateful<Div> {
    let trailing = submenu.value.as_ref().map(|value| value_text(value, width, submenu.enabled, theme));
    let hovered = hover(theme);
    row_base(id, &submenu.label, submenu.enabled, theme)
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

fn item_row(id: impl Into<gpui_kit::ElementId>, item: &Item, width: f32, model: &Entity<Model>, theme: &Theme) -> Stateful<Div> {
    let checked = item.checked == Some(true);
    let icon = match (item.icon, checked) {
        (Some(icon), _) => Some(row_icon(icon)),
        (None, true) => Some(Icon::new(AppIcon::Check).text_color(if item.enabled { theme.foreground } else { theme.muted_foreground })),
        (None, false) => None,
    };
    let trailing = match (item.delay, &item.badge) {
        (Some(delay), _) => {
            let color = crate::view::widgets::delay_ink(delay, theme);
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

fn switch_row(id: (&'static str, usize), item: &Item, model: &Entity<Model>, theme: &Rc<Theme>) -> Stateful<Div> {
    let on = item.checked == Some(true);
    let (model, action) = (model.clone(), item.action.clone());
    row_base(id, &item.label, item.enabled, theme)
        .role(Role::MenuItemCheckBox)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .child(icon_slot(item.icon.map(row_icon), item.enabled, theme))
        .child(label(&item.label))
        .child(TactileSwitch::new(("tray-switch", id.1)).checked(on).small().tab_stop(false).disabled(!item.enabled).accessibility_label(item.label.clone()).theme(theme.clone()))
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
            .mb(px(FIGURES_GAP))
            .h(px(FIGURES - FIGURES_GAP))
            .px_2p5()
            .gap_1p5()
            .rounded(px(CHIP_RADIUS))
            .bg(theme.foreground.opacity(0.05))
            .children(stats.iter().map(|(stat, value)| figure(*stat, value, theme)))
    });
    let (model, action) = (model.clone(), header.action.clone());
    let (hovered, ring) = (hover(theme), theme.ring);
    v_flex()
        .id("tray-header")
        .role(Role::MenuItem)
        .aria_label(header.status.clone())
        .flex_shrink_0()
        .rounded(px(CHIP_RADIUS))
        .hover(move |s| s.bg(hovered))
        .focus_visible(move |s| s.bg(hovered).shadow(focus_ring(ring)))
        .child(status)
        .children(figures)
        .on_click(move |_, window, cx| act(&model, Some(action.clone()), window, cx))
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn group(members: usize, selected: Option<usize>) -> Vec<Entry> {
        let item = |label: String, checked: Option<bool>| Entry::Item(Item { label, icon: None, delay: None, badge: None, enabled: true, checked, action: None });
        let mut entries = vec![item("测速".into(), None), Entry::Separator];
        entries.extend((0..members).map(|i| item(format!("node {i}"), Some(selected == Some(i)))));
        entries
    }

    fn end(member: usize) -> f32 {
        PADDING + ROW + SEPARATOR + ROW * (member + 1) as f32 + PADDING
    }

    const VIEWPORT: f32 = SUBMENU_HEIGHT - 2. * BORDER;

    #[test]
    fn the_checked_member_is_found() {
        assert_eq!(checked(&group(30, Some(24))), Some(26));
        assert_eq!(checked(&group(30, None)), None);
    }

    #[test]
    fn a_member_in_view_keeps_the_offset() {
        let entries = group(30, None);
        assert_eq!(reveal(&entries, 2 + 10, SUBMENU_HEIGHT, 0., PADDING, 1.), 0.);
        assert_eq!(reveal(&entries, 2 + 20, SUBMENU_HEIGHT, 300., PADDING, 1.), 300.);
    }

    #[test]
    fn a_member_below_the_view_ends_at_the_bottom_edge() {
        let entries = group(30, None);
        assert_eq!(reveal(&entries, 2 + 11, SUBMENU_HEIGHT, 0., PADDING, 1.), end(11) - VIEWPORT);
        let last = reveal(&entries, 2 + 29, SUBMENU_HEIGHT, 0., PADDING, 1.);
        assert_eq!(last, rows_height(&entries, 1.) - 2. * BORDER - VIEWPORT);
        assert_eq!(reveal(&entries, 2 + 11, 200., 0., PADDING, 1.), end(11) - (200. - 2. * BORDER));
    }

    #[test]
    fn a_member_above_the_view_starts_at_the_top_edge() {
        let entries = group(30, None);
        assert_eq!(reveal(&entries, 0, SUBMENU_HEIGHT, 549., PADDING, 1.), 0.);
        assert_eq!(reveal(&entries, 2 + 5, SUBMENU_HEIGHT, 549., PADDING, 1.), ROW + SEPARATOR + ROW * 5.);
    }

    #[test]
    fn without_a_margin_only_the_hidden_part_scrolls_in() {
        let entries = group(30, None);
        assert_eq!(reveal(&entries, 2 + 11, SUBMENU_HEIGHT, 383., 0., 1.), 373.);
        assert_eq!(reveal(&entries, 2 + 11, SUBMENU_HEIGHT, 0., 0., 1.), 5.);
        assert_eq!(reveal(&entries, 0, SUBMENU_HEIGHT, 2., 0., 1.), 2.);
    }

    #[test]
    fn lengths_snap_like_gpui() {
        let device = |length: f32, scale: f32| (snap(length, scale) * scale * 1000.).round() / 1000.;
        assert_eq!(device(30., 1.25), 37.);
        assert_eq!(device(9., 1.75), 16.);
        assert_eq!(device(9., 1.25), 11.);
        assert_eq!(device(30., 2.), 60.);
    }

    #[test]
    fn the_header_is_as_tall_as_its_parts_laid_out() {
        let header = |stats| Entry::Header(Header { status: String::new(), health: app_state::helper::Health::Running, version: None, stats, action: Action::ShowWindow });
        let scale = 134. / 96.;
        assert_eq!((entry_height(&header(Some(Vec::new())), scale) * scale * 1000.).round() / 1000., 125.);
        assert_eq!((entry_height(&header(None), scale) * scale * 1000.).round() / 1000., 50.);
    }

    #[test]
    fn the_offset_follows_the_rows_as_laid_out_in_device_pixels() {
        let entries = group(30, None);
        let device = |offset: f32, scale: f32| (offset * scale * 1000.).round() / 1000.;
        assert_eq!(device(reveal(&entries, 2 + 11, SUBMENU_HEIGHT, 0., snap(PADDING, 1.33), 1.33), 1.33), 12.);
        assert_eq!(device(reveal(&entries, 2 + 11, SUBMENU_HEIGHT, 0., snap(PADDING, 1.25), 1.25), 1.25), 4.);
        assert_eq!(device(reveal(&entries, 2 + 12, SUBMENU_HEIGHT, 0., snap(PADDING, 1.25), 1.25), 1.25), 41.);
    }

    #[test]
    fn nested_submenus_report_their_depth_and_tallest_panel() {
        let leaf = Entry::Submenu(Submenu { label: "节点选择".into(), icon: None, value: None, enabled: true, entries: group(20, None) });
        let outer = Entry::Submenu(Submenu { label: "策略组".into(), icon: None, value: None, enabled: true, entries: vec![leaf] });
        let entries = [outer];
        assert_eq!(submenu_depth(&entries), 2);
        assert_eq!(tallest_submenu(&entries, 1.), SUBMENU_HEIGHT);
    }
}
