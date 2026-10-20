//! The one dropdown of the app, for picking a profile, a group or a node.
//!
//! gpui-component's Select is a form control: a stiff box and a plain list. This one is built on
//! the bare popover of gpui-base so the trigger can be anything (a field, a title, a big node
//! name) and the list can carry what a pick needs: a check on the current item, a quiet second
//! line, a colored value on the right (a delay). The surface fades in while sliding the last few
//! pixels down out of the trigger, and its shadow comes in with it.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::Popover;
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, Animation, AnimationExt, AnyElement, App, BoxShadow, ElementId, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    div, hsla, px,
};

const ENTER: Duration = Duration::from_millis(160);
/// How far above its resting place the surface starts.
const TRAVEL: f32 = -6.;

#[derive(Clone)]
pub struct PickerItem {
    pub value: SharedString,
    pub label: SharedString,
    /// A quiet second line.
    pub detail: Option<SharedString>,
    /// A short value at the right edge, in its own color.
    pub trailing: Option<(SharedString, Hsla)>,
}

impl PickerItem {
    pub fn new(value: impl Into<SharedString>) -> Self {
        let value = value.into();
        Self { label: value.clone(), value, detail: None, trailing: None }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn trailing(mut self, text: impl Into<SharedString>, color: Hsla) -> Self {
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
    title: Option<SharedString>,
    trigger: Trigger,
    on_pick: OnPick,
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
            anchor: Anchor::TopLeft,
            title: None,
            trigger: Box::new(trigger),
            on_pick: Rc::new(on_pick),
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

    /// Which corner of the trigger the list hangs from.
    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    /// A small heading over the list.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }
}

/// The surface's shadow at `strength` of its full ink: a hairline ring and a soft drop.
fn shadow(ring: Hsla, strength: f32) -> Vec<BoxShadow> {
    let ink = |a: f32| hsla(0., 0., 0., a * strength);
    vec![
        BoxShadow { color: ring.opacity(strength), offset: gpui_kit::point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(1.), inset: false },
        BoxShadow { color: ink(0.10), offset: gpui_kit::point(px(0.), px(8.)), blur_radius: px(10.), spread_radius: px(-4.), inset: false },
        BoxShadow { color: ink(0.06), offset: gpui_kit::point(px(0.), px(2.)), blur_radius: px(3.), spread_radius: px(-1.), inset: false },
    ]
}

impl RenderOnce for Picker {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let Picker { id, items, selected, width, anchor, title, trigger, on_pick } = self;
        let surface_id = ElementId::from(SharedString::from(format!("{id:?}-surface")));
        Popover::new(id)
            .anchor(anchor)
            .offset(px(6.))
            .trigger_with(move |open, _, cx| trigger(open, cx))
            .content(move |_, _, cx| {
                let state = cx.entity();
                let theme = cx.theme().clone();
                let ring = theme.foreground.opacity(0.08);
                let rows = items.into_iter().enumerate().map(|(i, item)| {
                    let current = selected.as_ref() == Some(&item.value);
                    let (state, on_pick, value) = (state.clone(), on_pick.clone(), item.value.clone());
                    h_flex()
                        .id(("pick", i))
                        .role(Role::MenuItemRadio)
                        .aria_label(item.label.clone())
                        .min_h(px(32.))
                        .px_2()
                        .py_1p5()
                        .gap_2()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, window, cx| {
                            state.update(cx, |s, cx| s.dismiss(window, cx));
                            on_pick(&value, window, cx);
                        })
                        .child(
                            div()
                                .w(px(16.))
                                .flex_shrink_0()
                                .text_color(theme.primary)
                                .when(current, |el| el.child(Icon::new(IconName::Check).size(px(14.)))),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .truncate()
                                        .when(current, |el| el.font_weight(FontWeight::MEDIUM))
                                        .child(item.label),
                                )
                                .children(item.detail.map(|d| {
                                    div().text_xs().text_color(theme.muted_foreground).truncate().child(d)
                                })),
                        )
                        .children(item.trailing.map(|(text, color)| {
                            div().flex_shrink_0().text_xs().font_weight(FontWeight::MEDIUM).text_color(color).child(text)
                        }))
                });
                v_flex()
                    .id("picker-surface")
                    .role(Role::Menu)
                    .relative()
                    .w(width)
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .p_1()
                    .rounded_lg()
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .children(title.map(|t| {
                        div().px_2().pt_1p5().pb_1().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(t)
                    }))
                    .children(rows)
                    .with_animation(
                        surface_id,
                        Animation::new(ENTER).with_easing(|t: f32| 1. - (1. - t).powi(3)),
                        move |surface, delta| {
                            // The shadow follows the cube of the fade: a translucent surface
                            // does not hide its own shadow, which would show through as a slab.
                            surface.top(px(TRAVEL * (1. - delta))).opacity(delta).shadow(shadow(ring, delta * delta * delta))
                        },
                    )
            })
    }
}

/// A field-like trigger: an icon, the current value and an up-down chevron. Open, it takes the
/// focus ring.
pub fn field(icon: IconName, label: impl Into<SharedString>, open: bool, cx: &App) -> gpui_kit::Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .h(px(34.))
        .px_2p5()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(if open { theme.ring } else { theme.border })
        .bg(theme.background)
        .shadow_xs()
        .cursor_pointer()
        .hover(|s| s.bg(theme.secondary.opacity(0.6)))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(15.))))
        .child(div().flex_1().min_w_0().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(label.into()))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(IconName::ChevronsUpDown).size(px(14.))))
}
