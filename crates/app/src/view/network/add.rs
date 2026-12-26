use gpui_kit::component::{ActiveTheme, Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, Role, StatefulInteractiveElement, Styled,
    TestSupportExt as _, WeakEntity, Window, div, px,
};

use super::super::look::LOOK;
use super::item::{Card, Group, Item};
use super::{ADD, LOCKED, locked};
use crate::assets::AppIcon;
use crate::model::Model;
use crate::view::motion::Fold;
use crate::view::tools::group;
use crate::view::widgets::{Pressable, TILE_RADIUS, accent_ink, control_hover, hairline, quiet_ink, tooltip};
use crate::view::{MainView, drawer};

pub fn open(card: Card, model: &Entity<Model>, window: &mut Window, cx: &mut Context<MainView>) {
    let main = cx.entity();
    let view = cx.new(|cx| {
        cx.observe(&main, |_, _, cx| cx.notify()).detach();
        AddView { card, model: model.clone(), main: main.downgrade() }
    });
    drawer::open(ADD, view, window, cx);
}

struct AddView {
    card: Card,
    model: Entity<Model>,
    main: WeakEntity<MainView>,
}

impl AddView {
    fn missing(&self, item: Item, cx: &App) -> bool {
        self.main.upgrade().is_some_and(|main| !main.read(cx).network_inputs.shows(item, self.model.read(cx).overrides()))
    }

    fn pick(&mut self, item: Item, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.clone();
        self.main.update(cx, |main, cx| main.network_inputs.add(item, &model, window, cx)).ok();
        if !self.card.items().any(|item| self.missing(item, cx)) {
            drawer::close(window, cx);
        }
    }

    fn section(&self, index: usize, (title, items): Group, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let mut separated = false;
        let rows = items.iter().map(|&item| {
            let missing = self.missing(item, cx);
            let row = self.row(item, separated, theme, cx);
            separated |= missing;
            Fold::new(("missing-override", item as usize), missing, row)
        });
        let body = v_flex()
            .pb_4()
            .gap_2()
            .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(quiet_ink(theme)).child(title))
            .child(group(theme).overflow_hidden().children(rows));
        Fold::new(("missing-overrides", index), items.iter().any(|&item| self.missing(item, cx)), body).into_any_element()
    }

    fn row(&self, item: Item, separated: bool, theme: &Theme, cx: &Context<Self>) -> impl IntoElement {
        let hover = control_hover(theme);
        let text = v_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(item.label()))
            .child(div().text_xs().text_color(theme.muted_foreground).child(item.hint()));
        let button = h_flex()
            .id(("pick-override", item as usize))
            .test_support()
            .role(Role::Button)
            .aria_label(item.label())
            .px_3p5()
            .py_2p5()
            .gap_3()
            .rounded(px(TILE_RADIUS))
            .child(text)
            .child(div().flex_shrink_0().text_color(accent_ink(theme)).child(Icon::new(AppIcon::PlusCircle).size(px(17.))))
            .map(|el| {
                if locked(&self.model, cx) {
                    return el.opacity(0.5).tooltip(tooltip(LOCKED));
                }
                el.pressable_row(theme).cursor(LOOK.control_cursor).hover(move |s| s.bg(hover)).on_click(cx.listener(move |this, _, window, cx| this.pick(item, window, cx)))
            });
        v_flex().when(separated, |el| el.child(div().h(px(1.)).mx_3p5().bg(hairline(theme)))).child(button)
    }
}

impl Render for AddView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("add-overrides")
            .size_full()
            .overflow_y_scroll()
            .child(v_flex().pt_1().px(px(drawer::PADDING_X)).children(self.card.groups().iter().enumerate().map(|(index, group)| self.section(index, *group, theme, cx))))
    }
}
