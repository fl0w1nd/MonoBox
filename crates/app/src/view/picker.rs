//! The one dropdown of the app, for picking a profile, a group or a node.
//!
//! gpui-component's Select is a form control: a stiff box and a plain list. This one is built on
//! the bare popover of gpui-base so the trigger can be anything (a field, a title, a big node
//! name) and the list can carry what a pick needs: a check on the current item and a quiet second
//! line. The surface fades in while sliding the last few
//! pixels down out of the trigger, and its shadow comes in with it.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::Popover;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, Animation, AnimationExt, AnyElement, App, ElementId, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    div, px,
};

use crate::assets::AppIcon;

use super::widgets::Pressable;

const ENTER: Duration = Duration::from_millis(160);
/// How far above its resting place the surface starts.
const TRAVEL: f32 = -6.;

#[derive(Clone)]
pub struct PickerItem {
    pub value: SharedString,
    pub label: SharedString,
    /// A quiet second line.
    pub detail: Option<SharedString>,
    /// A rule above the item, setting it apart from the ones before.
    pub apart: bool,
    /// A short fact at the end of the row, in its own color if any.
    pub trailing: Option<(SharedString, Option<Hsla>)>,
    /// A thin bar under the row, `fraction` full in its color.
    pub meter: Option<(f32, Hsla)>,
}

impl PickerItem {
    pub fn new(value: impl Into<SharedString>) -> Self {
        let value = value.into();
        Self { label: value.clone(), value, detail: None, apart: false, trailing: None, meter: None }
    }

    /// Shown in place of the value.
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

    pub fn meter(mut self, fraction: f32, color: Hsla) -> Self {
        self.meter = Some((fraction, color));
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
    title: Option<SharedString>,
    trigger: Trigger,
    on_pick: OnPick,
    disabled: bool,
}

impl Picker {
    /// `trigger` is told whether the list is open, to show it.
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
            title: None,
            trigger: Box::new(trigger),
            on_pick: Rc::new(on_pick),
            disabled: false,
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

    /// Dimmed, and does not open: the trigger without its list, under a cover that takes the
    /// pointer.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// A small heading over the list.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }
}

impl RenderOnce for Picker {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Picker { id, items, selected, width, title, trigger, on_pick, disabled } = self;
        if disabled {
            return div()
                .relative()
                .min_w_0()
                .opacity(0.5)
                .child(trigger(false, cx))
                .child(div().absolute().inset_0().occlude())
                .into_any_element();
        }
        let surface_id = ElementId::from(SharedString::from(format!("{id:?}-surface")));
        Popover::new(id)
            .anchor(Anchor::TopLeft)
            .offset(px(6.))
            // In a row, the trigger's box is as wide as the trigger and gives way to its neighbors.
            .min_w_0()
            .trigger_with(move |open, _, cx| trigger(open, cx))
            .content(move |_, _, cx| {
                let state = cx.entity();
                let theme = cx.theme().clone();
                let ring = super::widgets::hairline(&theme);
                let rows = items.into_iter().enumerate().flat_map(|(i, item)| {
                    let current = selected.as_ref() == Some(&item.value);
                    let (state, on_pick, value) = (state.clone(), on_pick.clone(), item.value.clone());
                    let rule = item.apart.then(|| div().mx_2().my_1().h(px(1.)).bg(ring).into_any_element());
                    let tile = super::widgets::menu_row_hover(&theme);
                    let name = item.label.clone();
                    let line = h_flex()
                        .gap_2()
                        .child(
                            div()
                                .w(px(16.))
                                .flex_shrink_0()
                                .text_color(theme.primary)
                                .when(current, |el| el.child(Icon::new(AppIcon::Check).size(px(14.)))),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .truncate()
                                        .font_weight(if current { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                        .child(item.label),
                                )
                                .children(item.detail.map(|d| {
                                    div().text_xs().text_color(theme.muted_foreground).truncate().child(d)
                                })),
                        )
                        .children(item.trailing.map(|(text, color)| {
                            div().flex_shrink_0().text_xs().text_color(color.unwrap_or(theme.muted_foreground)).child(text)
                        }));
                    let meter = item.meter.map(|(fraction, color)| {
                        div()
                            .h(px(4.))
                            .rounded_full()
                            .bg(theme.foreground.opacity(0.07))
                            .child(div().h_full().rounded_full().w(gpui_kit::relative(fraction.clamp(0., 1.))).bg(color))
                    });
                    let row = v_flex()
                        .id(("pick", i))
                        .role(Role::MenuItemRadio)
                        .aria_label(name)
                        .aria_selected(current)
                        .min_h(px(36.))
                        .justify_center()
                        .px_2p5()
                        .py(px(7.))
                        .gap_1p5()
                        .rounded(px(super::widgets::TILE_RADIUS))
                        .pressable_row(&theme)
                        .cursor_pointer()
                        .when(current, |el| el.bg(tile))
                        .hover(|s| s.bg(tile))
                        .on_click(move |_, window, cx| {
                            state.update(cx, |s, cx| s.dismiss(window, cx));
                            on_pick(&value, window, cx);
                        })
                        .child(line)
                        .children(meter)
                        .into_any_element();
                    rule.into_iter().chain([row])
                });
                v_flex()
                    .id("picker-surface")
                    .role(Role::Menu)
                    .relative()
                    .w(width)
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .p_1p5()
                    .rounded(px(super::widgets::POPOVER_RADIUS))
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .children(title.map(|t| {
                        div().px_2p5().pt_1p5().pb_1().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(t)
                    }))
                    .children(rows)
                    .with_animation(
                        surface_id,
                        Animation::new(ENTER).with_easing(|t: f32| 1. - (1. - t).powi(3)),
                        move |surface, delta| {
                            // The shadow follows the cube of the fade: a translucent surface
                            // does not hide its own shadow, which would show through as a slab.
                            surface.top(px(TRAVEL * (1. - delta))).opacity(delta).shadow(super::widgets::fading_popover_shadow(ring, delta * delta * delta))
                        },
                    )
            })
            .into_any_element()
    }
}

/// A raised trigger on a card: an icon, the current value and an up-down chevron on a crisp
/// button-like surface. Open, it takes the focus ring.
pub fn field(name: &'static str, icon: impl Into<Icon>, label: impl Into<SharedString>, open: bool, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let theme = cx.theme();
    let hover_bg = super::widgets::raised_hover(theme);
    let hover_border = super::widgets::control_border_hover(theme);
    h_flex()
        .id("picker-field")
        .role(Role::ComboBox)
        .aria_label(name)
        .w_full()
        .h(px(29.))
        .px_2p5()
        .gap_2()
        .rounded(px(super::widgets::CONTROL_RADIUS))
        .border_1()
        .border_color(if open { theme.ring } else { super::widgets::control_border(theme) })
        .bg(super::widgets::raised_background(theme))
        .shadow(super::widgets::raised_shadow(theme))
        .pressable(theme)
        .cursor_pointer()
        .when(!open, |el| el.hover(move |s| s.bg(hover_bg).border_color(hover_border)))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(14.))))
        .child(div().flex_1().min_w_0().text_size(px(13.)).font_weight(FontWeight::MEDIUM).truncate().child(label.into()))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::CaretUpDown).size(px(13.))))
}
