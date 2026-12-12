use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::Popover;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, Animation, AnimationExt, AnyElement, App, ElementId, FontWeight, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, RenderOnce, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window,
    div, px,
};

use crate::assets::AppIcon;

use super::widgets::Pressable;

const ENTER: Duration = Duration::from_millis(160);
const TRAVEL: f32 = -6.;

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
    title: Option<SharedString>,
    trigger: Trigger,
    on_pick: OnPick,
    disabled: bool,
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

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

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
            .min_w_0()
            .trigger_with(move |open, _, cx| trigger(open, cx))
            .content(move |_, window, cx| {
                let state = cx.entity();
                let scroll = window.use_keyed_state((surface_id.clone(), "scroll"), cx, |window, _| {
                    let scroll = ScrollHandle::new();
                    let mut index = usize::from(title.is_some());
                    for item in &items {
                        index += usize::from(item.apart);
                        if selected.as_ref() == Some(&item.value) {
                            let handle = scroll.clone();
                            let view = window.current_view();
                            window.on_next_frame(move |_, cx| {
                                handle.scroll_to_item(index);
                                cx.notify(view);
                            });
                            break;
                        }
                        index += 1;
                    }
                    scroll
                });
                let theme = cx.theme().clone();
                let ring = super::widgets::hairline(&theme);
                let rows = items.into_iter().enumerate().flat_map(|(i, item)| {
                    let current = selected.as_ref() == Some(&item.value);
                    let (state, on_pick, value) = (state.clone(), on_pick.clone(), item.value.clone());
                    let rule = item.apart.then(|| div().flex_shrink_0().mx_2().my_1().h(px(1.)).bg(ring).into_any_element());
                    let tile = super::widgets::menu_row_hover(&theme);
                    let name = item.label.clone();
                    let line = h_flex()
                        .gap_2()
                        .child(
                            div()
                                .w(px(16.))
                                .flex_shrink_0()
                                .text_color(super::widgets::accent_ink(&theme))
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
                    let row = v_flex()
                        .id(("pick", i))
                        .role(Role::MenuItemRadio)
                        .aria_label(name)
                        .aria_selected(current)
                        .flex_shrink_0()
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
                    .track_scroll(scroll.read(cx))
                    .p_1p5()
                    .rounded(px(super::widgets::POPOVER_RADIUS))
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .children(title.map(|t| {
                        div().flex_shrink_0().px_2p5().pt_1p5().pb_1().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(t)
                    }))
                    .children(rows)
                    .with_animation(
                        surface_id,
                        Animation::new(ENTER).with_easing(|t: f32| 1. - (1. - t).powi(3)),
                        move |surface, delta| {
                            surface.top(px(TRAVEL * (1. - delta))).opacity(delta).shadow(super::widgets::fading_popover_shadow(ring, delta * delta * delta))
                        },
                    )
            })
            .into_any_element()
    }
}

pub fn field(name: &'static str, icon: impl Into<Icon>, label: impl Into<SharedString>, open: bool, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let theme = cx.theme();
    let dark = theme.is_dark();
    let (rest_bg, rest_border, shadow): (gpui_kit::Background, _, _) = if dark {
        (super::widgets::raised_background(theme), super::widgets::control_border(theme), super::widgets::raised_shadow(theme))
    } else {
        (super::widgets::node_background(theme).into(), gpui_kit::transparent_black(), Vec::new())
    };
    let hover_bg: gpui_kit::Hsla = if dark { super::widgets::raised_hover(theme) } else { gpui_kit::rgb(0xe5e2ea).into() };
    let hover_border = if dark { super::widgets::control_border_hover(theme) } else { rest_border };
    h_flex()
        .id("picker-field")
        .role(Role::ComboBox)
        .aria_label(name)
        .w_full()
        .h(px(super::widgets::CONTROL_HEIGHT))
        .px_2p5()
        .gap_2()
        .rounded(px(super::widgets::CONTROL_RADIUS))
        .border_1()
        .border_color(if open { theme.ring } else { rest_border })
        .bg(rest_bg)
        .shadow(shadow)
        .pressable(theme)
        .cursor_pointer()
        .when(!open, |el| el.hover(move |s| s.bg(hover_bg).border_color(hover_border)))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(icon).size(px(14.))))
        .child(div().flex_1().min_w_0().text_size(px(13.)).font_weight(FontWeight::MEDIUM).truncate().child(label.into()))
        .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::CaretUpDown).size(px(13.))))
}
