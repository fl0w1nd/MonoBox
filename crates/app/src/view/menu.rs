use std::rc::Rc;

use gpui_kit::component::Selectable;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{Anchor, App, Context, DismissEvent, ElementId, Entity, Focusable, IntoElement, ParentElement, RenderOnce, Styled, Subscription, Window, div, px};

use super::motion::popped;
use super::popover::{Popover, Shown};
use super::press::PressButton;

const GAP: f32 = 4.;

type Build = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

#[derive(IntoElement)]
pub struct Menu {
    id: ElementId,
    trigger: PressButton,
    anchor: Anchor,
    build: Build,
}

impl Menu {
    pub fn new(id: ElementId, trigger: PressButton, anchor: Anchor, build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static) -> Self {
        Self { id, trigger, anchor, build: Rc::new(build) }
    }
}

impl RenderOnce for Menu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, trigger, anchor, build } = self;
        let shown = window.use_keyed_state((id.clone(), "menu"), cx, |_, _| None::<(Entity<PopupMenu>, Subscription)>);
        let previous = shown.clone();
        Popover::new(
            (id, "popover"),
            anchor,
            px(GAP),
            move |open, _| trigger.open(open).into_any_element(),
            move |Shown { progress, popover, .. }, window, cx| {
                let menu = shown.read(cx).as_ref().map(|(menu, _)| menu.clone()).unwrap_or_else(|| {
                    let build = build.clone();
                    let menu = PopupMenu::build(window, cx, move |menu, window, cx| build(menu, window, cx));
                    menu.focus_handle(cx).focus(window, cx);
                    let dismissed = window.subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
                        popover.update(cx, |popover, cx| popover.dismiss(window, cx)).ok();
                    });
                    shown.update(cx, |shown, _| *shown = Some((menu.clone(), dismissed)));
                    menu
                });
                popped(div().relative().child(menu), progress, -1., None).into_any_element()
            },
        )
        .overlay_closable(false)
        .on_open(move |_, cx| previous.update(cx, |menu, _| *menu = None))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::TestAppContext;
    use gpui_kit::component::menu::PopupMenuItem;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Render};

    use super::*;
    use crate::view::drawer;
    use crate::view::test_ui::Ui;
    use crate::view::widgets::quiet_button;

    struct Body(Rc<Cell<usize>>);

    impl Render for Body {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let picked = self.0.clone();
            div().size_full().child(quiet_button("more", cx).label("更多").menu(Anchor::TopLeft, move |menu, _, _| {
                let picked = picked.clone();
                menu.item(PopupMenuItem::new("条目").on_click(move |_, _, _| picked.set(picked.get() + 1)))
            }))
        }
    }

    #[gpui_kit::test]
    async fn keys_pick_from_the_menu_and_escape_closes_it_before_the_drawer(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let picked = Rc::new(Cell::new(0));
        ui.act(cx, |window, cx| {
            let body = cx.new(|_| Body(picked.clone()));
            drawer::open("标题", body, window, cx);
        });
        let open = |cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                window.click("more", cx);
            });
            ui.act(cx, |window, cx| window.render_frame(cx));
        };
        open(cx);
        ui.press("down", cx);
        ui.press("enter", cx);
        assert_eq!(picked.get(), 1);
        open(cx);
        ui.press("escape", cx);
        assert!(cx.update(|cx| drawer::is_open(cx)));
        ui.press("down", cx);
        ui.press("enter", cx);
        assert_eq!(picked.get(), 1);
        ui.press("escape", cx);
        assert!(!cx.update(|cx| drawer::is_open(cx)));
    }
}
