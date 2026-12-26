use std::rc::Rc;

use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, App, ElementId, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Window,
    div, px,
};

use crate::assets::AppIcon;

use super::popover::{Popover, Shown};
use super::look::LOOK;
use super::widgets::{Pressable, dropdown, dropdown_caret, flag_text};

#[derive(Clone)]
pub struct PickerItem {
    pub value: SharedString,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub apart: bool,
    pub trailing: Option<(SharedString, Option<Hsla>)>,
}

impl PickerItem {
    pub fn new(value: impl Into<SharedString>) -> Self {
        let value = value.into();
        Self { label: value.clone(), value, detail: None, apart: false, trailing: None }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn apart(mut self) -> Self {
        self.apart = true;
        self
    }

    pub fn trailing(mut self, text: impl Into<SharedString>, color: Option<Hsla>) -> Self {
        self.trailing = Some((text.into(), color));
        self
    }
}

type Trigger = Box<dyn FnOnce(bool, &App) -> AnyElement>;
type OnPick = Rc<dyn Fn(&SharedString, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Picker {
    id: ElementId,
    items: Vec<PickerItem>,
    selected: Option<SharedString>,
    width: Pixels,
    anchor: Anchor,
    trigger: Trigger,
    on_pick: OnPick,
    disabled: bool,
    whole_labels: bool,
    style: StyleRefinement,
}

impl Styled for Picker {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Picker {
    pub fn new(
        id: impl Into<ElementId>,
        trigger: impl FnOnce(bool, &App) -> AnyElement + 'static,
        on_pick: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            items: Vec::new(),
            selected: None,
            width: px(240.),
            anchor: Anchor::TopLeft,
            trigger: Box::new(trigger),
            on_pick: Rc::new(on_pick),
            disabled: false,
            whole_labels: false,
            style: StyleRefinement::default().min_w_0(),
        }
    }

    pub fn items(mut self, items: impl IntoIterator<Item = PickerItem>) -> Self {
        self.items = items.into_iter().collect();
        self
    }

    pub fn selected(mut self, value: Option<impl Into<SharedString>>) -> Self {
        self.selected = value.map(Into::into);
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    pub fn whole_labels(mut self) -> Self {
        self.whole_labels = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for Picker {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Picker { id, items, selected, width, anchor, trigger, on_pick, disabled, whole_labels, style } = self;
        if disabled {
            return div()
                .relative()
                .min_w_0()
                .opacity(0.5)
                .child(trigger(false, cx))
                .child(div().absolute().inset_0().occlude())
                .into_any_element();
        }
        let selected_row = items.iter().position(|item| selected.as_ref() == Some(&item.value)).map(|at| at + items[..=at].iter().filter(|item| item.apart).count());
        let mut popover = Popover::new(id, anchor, px(6.), trigger, move |Shown { progress, scroll, popover }, window, cx| {
            let theme = cx.theme().clone();
            let ring = super::widgets::hairline(&theme);
            let rows = items.iter().cloned().enumerate().flat_map(|(i, item)| {
                let current = selected.as_ref() == Some(&item.value);
                let (popover, on_pick, value) = (popover.clone(), on_pick.clone(), item.value.clone());
                let rule = item.apart.then(|| div().flex_shrink_0().mx_2().my_1().h(px(1.)).bg(ring).into_any_element());
                let (row_look, filled) = (&LOOK.menu, LOOK.menu.filled_highlight);
                let tile = super::widgets::menu_row_hover(&theme);
                let group = SharedString::from(format!("pick-{i}"));
                let focus = window.use_keyed_state(("pick-focus", i), cx, |_, cx| cx.focus_handle().tab_stop(true).tab_index(0)).read(cx).clone();
                let keyed = filled && focus.is_focused(window) && window.last_input_was_keyboard();
                let name = item.label.clone();
                let line = h_flex()
                    .gap_2()
                    .child(
                        div()
                            .w(px(16.))
                            .flex_shrink_0()
                            .when(!filled, |el| el.text_color(super::widgets::accent_ink(&theme)))
                            .when(current, |el| el.child(Icon::new(AppIcon::Check).size(px(14.)))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(row_look.text))
                                    .map(|el| if whole_labels { el.whitespace_normal() } else { el.truncate() })
                                    .font_weight(if current { row_look.picked_weight } else { row_look.weight })
                                    .child(super::widgets::flag_text(&item.label)),
                            )
                            .children(item.detail.map(|d| {
                                div().text_xs().map(|el| if filled { el.opacity(0.62) } else { el.text_color(theme.muted_foreground) }).truncate().child(d)
                            })),
                    )
                    .children(item.trailing.map(|(text, color)| {
                        // GPUI resolves group_hover text colors at layout time only for elements with an id.
                        let el = div().id("trailing").flex_shrink_0().text_xs();
                        match color {
                            None if filled => el.opacity(0.62),
                            color => el.text_color(color.unwrap_or(theme.muted_foreground)),
                        }
                        .when(filled, |el| el.group_hover(group.clone(), |s| s.text_color(gpui_kit::white())))
                        .when(keyed, |el| el.text_color(gpui_kit::white()))
                        .child(text)
                    }));
                let row = v_flex()
                    .id(("pick", i))
                    .test_support()
                    .role(Role::MenuItemRadio)
                    .aria_label(name)
                    .aria_selected(current)
                    .track_focus(&focus)
                    .group(group.clone())
                    .when_some(row_look.line_height, |el, height| el.line_height(px(height)))
                    .flex_shrink_0()
                    .min_h(px(row_look.height))
                    .justify_center()
                    .px_2p5()
                    .py(px(row_look.pad))
                    .gap_1p5()
                    .rounded(px(super::widgets::TILE_RADIUS))
                    .cursor(LOOK.control_cursor)
                    .map(|el| {
                        if filled {
                            let (accent, white) = (super::widgets::accent_color(), gpui_kit::white());
                            el.tab_index(0).focus_visible(move |s| s.bg(accent).text_color(white)).hover(move |s| s.bg(accent).text_color(white))
                        } else {
                            el.pressable_row(&theme).when(current, |el| el.bg(tile)).hover(|s| s.bg(tile))
                        }
                    })
                    .on_click(move |_, window, cx| {
                        popover.update(cx, |popover, cx| popover.dismiss(window, cx)).ok();
                        on_pick(&value, window, cx);
                    })
                    .child(line)
                    .into_any_element();
                rule.into_iter().chain([row])
            });
            let surface = v_flex()
                .id("picker-surface")
                .role(Role::Menu)
                .relative()
                .w(width)
                .max_h(px(360.))
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .p_1p5()
                .rounded(px(super::widgets::POPOVER_RADIUS))
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .children(rows);
            super::motion::popped(surface, progress, -1., Some(ring)).into_any_element()
        })
        .on_open(move |scroll, _| {
            if let Some(row) = selected_row {
                scroll.scroll_to_item(row);
            }
        });
        *popover.style() = style;
        popover.into_any_element()
    }
}

pub fn field(name: &'static str, icon: impl Into<Icon>, label: impl Into<SharedString>, open: bool, cx: &App) -> super::widgets::ObservedDiv {
    captioned_field(name, icon, None, label, open, cx)
}

pub fn captioned_field(name: &'static str, icon: impl Into<Icon>, caption: Option<&'static str>, label: impl Into<SharedString>, open: bool, cx: &App) -> super::widgets::ObservedDiv {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    dropdown("picker-field", name, &LOOK.field, open, theme)
        .w_full()
        .px_2p5()
        .gap_2()
        .child(div().flex_shrink_0().text_color(muted).child(Icon::new(icon).size(px(14.))))
        .children(caption.map(|caption| div().flex_shrink_0().text_xs().font_weight(FontWeight::NORMAL).text_color(muted).child(caption)))
        .child(div().flex_1().min_w_0().text_size(px(13.)).truncate().child(flag_text(&label.into())))
        .child(dropdown_caret(AppIcon::CaretUpDown, 13., theme).flex_shrink_0())
}
