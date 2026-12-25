use std::rc::Rc;

use gpui_kit::base::motion::{Easing, Presence, Transition};
use gpui_kit::base::{self, Popup, PopoverState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement, Pixels, RenderOnce, ScrollHandle, StyleRefinement, Styled, WeakEntity,
    Window, div,
};

use super::motion::{ENTER, EXIT, ease_out};

#[derive(Default)]
struct Opening {
    open: bool,
    scroll: ScrollHandle,
}

pub struct Shown {
    pub progress: f32,
    pub scroll: ScrollHandle,
    pub popover: WeakEntity<PopoverState>,
}

type Trigger = Box<dyn FnOnce(bool, &App) -> AnyElement>;
type Content = Rc<dyn Fn(Shown, &mut Window, &mut App) -> AnyElement>;
type OnOpen = Rc<dyn Fn(&ScrollHandle, &mut App)>;

#[derive(IntoElement)]
pub struct Popover {
    id: ElementId,
    anchor: Anchor,
    offset: Pixels,
    style: StyleRefinement,
    overlay_closable: bool,
    trigger: Trigger,
    content: Content,
    on_open: OnOpen,
}

impl Popover {
    pub fn new(
        id: impl Into<ElementId>,
        anchor: Anchor,
        offset: Pixels,
        trigger: impl FnOnce(bool, &App) -> AnyElement + 'static,
        content: impl Fn(Shown, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            anchor,
            offset,
            style: StyleRefinement::default(),
            overlay_closable: true,
            trigger: Box::new(trigger),
            content: Rc::new(content),
            on_open: Rc::new(|_, _| {}),
        }
    }

    pub fn overlay_closable(mut self, closable: bool) -> Self {
        self.overlay_closable = closable;
        self
    }

    pub fn on_open(mut self, on_open: impl Fn(&ScrollHandle, &mut App) + 'static) -> Self {
        self.on_open = Rc::new(on_open);
        self
    }
}

impl Styled for Popover {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Popover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, anchor, offset, style, overlay_closable, trigger, content, on_open } = self;
        let opening = window.use_keyed_state((id.clone(), "opening"), cx, |_, _| Opening::default());
        let (open, scroll) = (opening.read(cx).open, opening.read(cx).scroll.clone());
        let transition = Transition::new(if open { ENTER } else { EXIT }).easing(Easing::Custom(Rc::new(ease_out)));
        let presence = Presence::new((id.clone(), "presence"), open).transition(transition).sample(window, cx);
        let progress = presence.progress.clamp(0., 1.);
        let leaving = (!open && presence.should_render()).then(|| {
            let shown = Shown { progress, scroll: scroll.clone(), popover: WeakEntity::new_invalid() };
            div().relative().child(content(shown, window, cx)).child(div().absolute().inset_0().occlude())
        });
        let with_leaving = {
            let (id, style) = (ElementId::from((id.clone(), "leaving")), style.clone());
            move |trigger: AnyElement| {
                let mut popup = Popup::new(id, trigger).anchor(anchor).offset(offset);
                *popup.style() = style;
                popup.when_some(leaving, |popup, leaving| popup.content(leaving)).into_any_element()
            }
        };
        let mut popover = base::Popover::new(id).anchor(anchor).offset(offset).overlay_closable(overlay_closable);
        *popover.style() = style;
        popover
            .on_open_change(move |open, _, cx| {
                opening.update(cx, |opening, cx| {
                    opening.open = *open;
                    if *open {
                        opening.scroll = ScrollHandle::new();
                    }
                    cx.notify();
                });
                if *open {
                    let scroll = opening.read(cx).scroll.clone();
                    on_open(&scroll, cx);
                }
            })
            .trigger_with(move |open, _, cx| with_leaving(trigger(open, cx)))
            .content(move |_, window, cx| {
                let popover = cx.entity().downgrade();
                content(Shown { progress, scroll, popover }, window, cx)
            })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use gpui_kit::component::h_flex;
    use gpui_kit::component::menu::PopupMenuItem;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Bounds, Context, Render, ScrollDelta, StatefulInteractiveElement, TestAppContext, TestSupportExt, point, px};
    use helper_api::proto;

    use super::*;
    use crate::view::drawer;
    use crate::view::picker::{Picker, PickerItem};
    use crate::view::test_ui::Ui;
    use crate::view::widgets::quiet_button;

    #[derive(Default)]
    struct Counts {
        picked: Cell<usize>,
        under: Cell<usize>,
        beside: Cell<usize>,
    }

    struct Body(Rc<Counts>);

    impl Render for Body {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let counts = self.0.clone();
            let (menu, pick, under, beside) = (counts.clone(), counts.clone(), counts.clone(), counts);
            div()
                .size_full()
                .child(
                    h_flex()
                        .child(quiet_button("more", cx).label("更多").menu(Anchor::TopLeft, move |view, _, _| {
                            let menu = menu.clone();
                            view.item(PopupMenuItem::new("条目").on_click(move |_, _, _| menu.picked.set(menu.picked.get() + 1)))
                        }))
                        .child(div().w(px(150.)))
                        .child(
                            Picker::new("picker", |_, _| div().id("pick-field").test_support().w(px(60.)).h(px(30.)).into_any_element(), move |_, _, _| {
                                pick.picked.set(pick.picked.get() + 1)
                            })
                            .width(px(120.))
                            .items((0..40).map(|n| PickerItem::new(format!("{n}"))))
                            .selected(Some("30")),
                        ),
                )
                .child(div().id("under").test_support().w_full().h(px(100.)).on_click(move |_, _, _| under.under.set(under.under.get() + 1)))
                .child(div().mt(px(400.)).id("beside").test_support().w_full().h(px(30.)).on_click(move |_, _, _| beside.beside.set(beside.beside.get() + 1)))
        }
    }

    async fn ui(cx: &mut TestAppContext) -> (Ui, Rc<Counts>) {
        let ui = Ui::open(cx).await;
        cx.update(|cx| cx.set_reduce_motion(false));
        let counts = Rc::new(Counts::default());
        ui.act(cx, |window, cx| {
            let body = cx.new(|_| Body(counts.clone()));
            drawer::open("标题", body, window, cx);
        });
        for _ in 0..4 {
            pass(200, &ui, cx);
        }
        (ui, counts)
    }

    fn frame(ui: &Ui, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| window.render_frame(cx));
    }

    fn pass(millis: u64, ui: &Ui, cx: &mut TestAppContext) {
        cx.executor().advance_clock(Duration::from_millis(millis));
        frame(ui, cx);
    }

    fn at(id: &'static str, ui: &Ui, cx: &mut TestAppContext) -> Option<Bounds<Pixels>> {
        ui.act(cx, |window, _| window.try_find(id).map(|found| found.bounds()))
    }

    fn click(id: &'static str, ui: &Ui, cx: &mut TestAppContext) {
        ui.act(cx, |window, cx| window.click(id, cx));
        frame(ui, cx);
    }

    fn open(id: &'static str, ui: &Ui, cx: &mut TestAppContext) {
        click(id, ui, cx);
        pass(300, ui, cx);
        pass(16, ui, cx);
    }

    #[gpui_kit::test]
    async fn a_closed_menu_fades_where_it_was_and_leaves_the_keys_alone(cx: &mut TestAppContext) {
        let (ui, counts) = ui(cx).await;
        open("more", &ui, cx);
        let rest = at("popup-menu", &ui, cx).unwrap();
        ui.press("escape", cx);
        frame(&ui, cx);
        assert_eq!(at("popup-menu", &ui, cx), Some(rest));
        pass(60, &ui, cx);
        let halfway = at("popup-menu", &ui, cx).unwrap();
        assert!(halfway.origin.y < rest.origin.y && halfway.origin.x == rest.origin.x && halfway.size == rest.size);
        ui.press("down", cx);
        ui.press("enter", cx);
        assert_eq!(counts.picked.get(), 0);
        ui.press("escape", cx);
        assert!(!cx.update(|cx| drawer::is_open(cx)));
    }

    #[gpui_kit::test]
    async fn a_closed_menu_is_gone_once_it_has_faded(cx: &mut TestAppContext) {
        let (ui, _) = ui(cx).await;
        open("more", &ui, cx);
        ui.press("escape", cx);
        frame(&ui, cx);
        pass(130, &ui, cx);
        pass(16, &ui, cx);
        assert_eq!(at("popup-menu", &ui, cx), None);
    }

    #[gpui_kit::test]
    async fn a_second_click_on_a_fading_menu_does_nothing(cx: &mut TestAppContext) {
        let (ui, counts) = ui(cx).await;
        open("more", &ui, cx);
        let bounds = at("popup-menu", &ui, cx).unwrap();
        let middle = bounds.center() - bounds.origin;
        for _ in 0..2 {
            ui.act(cx, |window, cx| window.click_at("popup-menu", middle, cx));
            frame(&ui, cx);
        }
        assert_eq!((counts.picked.get(), counts.under.get()), (1, 0));
    }

    #[gpui_kit::test]
    async fn the_page_beside_a_fading_menu_takes_clicks(cx: &mut TestAppContext) {
        let (ui, counts) = ui(cx).await;
        open("more", &ui, cx);
        ui.press("escape", cx);
        pass(30, &ui, cx);
        assert!(at("popup-menu", &ui, cx).is_some());
        click("beside", &ui, cx);
        assert_eq!(counts.beside.get(), 1);
    }

    #[gpui_kit::test]
    async fn a_menu_opened_again_while_fading_works(cx: &mut TestAppContext) {
        let (ui, counts) = ui(cx).await;
        open("more", &ui, cx);
        ui.press("escape", cx);
        pass(60, &ui, cx);
        open("more", &ui, cx);
        ui.press("down", cx);
        ui.press("enter", cx);
        assert_eq!(counts.picked.get(), 1);
        pass(300, &ui, cx);
        pass(16, &ui, cx);
        assert_eq!(at("popup-menu", &ui, cx), None);
    }

    fn row(n: usize, ui: &Ui, cx: &mut TestAppContext) -> Option<Bounds<Pixels>> {
        ui.act(cx, |window, _| window.try_find(("pick", n)).map(|found| found.bounds()))
    }

    #[gpui_kit::test]
    async fn a_picker_opens_at_the_selected_item_and_fades_there(cx: &mut TestAppContext) {
        let (ui, counts) = ui(cx).await;
        for picked in 1..=2 {
            click("pick-field", &ui, cx);
            let field = at("pick-field", &ui, cx).unwrap();
            let first = row(30, &ui, cx).unwrap();
            assert!(first.origin.y > field.bottom() && first.bottom() < field.bottom() + px(370.), "{first:?}");
            pass(300, &ui, cx);
            pass(16, &ui, cx);
            let rest = row(30, &ui, cx).unwrap();
            ui.act(cx, |window, cx| window.click(("pick", 30usize), cx));
            frame(&ui, cx);
            assert_eq!(row(30, &ui, cx), Some(rest));
            assert_eq!(counts.picked.get(), picked);
            pass(130, &ui, cx);
            pass(16, &ui, cx);
            assert_eq!(row(30, &ui, cx), None);
        }
    }

    #[gpui_kit::test]
    async fn the_trigger_closes_an_open_menu_and_opens_a_fading_one(cx: &mut TestAppContext) {
        let (ui, _) = ui(cx).await;
        let shows = |ui: &Ui, cx: &mut TestAppContext| {
            pass(300, ui, cx);
            pass(16, ui, cx);
            at("popup-menu", ui, cx).is_some()
        };
        click("more", &ui, cx);
        assert!(shows(&ui, cx));
        click("more", &ui, cx);
        pass(40, &ui, cx);
        assert!(at("popup-menu", &ui, cx).is_some());
        click("more", &ui, cx);
        assert!(shows(&ui, cx));
        click("more", &ui, cx);
        assert!(!shows(&ui, cx));
    }

    #[gpui_kit::test]
    async fn a_fading_event_list_ignores_clicks_and_goes_away(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        cx.update(|cx| cx.set_reduce_motion(false));
        let event = |end: i64| proto::Event { kind: proto::EventKind::CoreExitedUnexpectedly.into(), end_time_ms: Some(end), ..Default::default() };
        let events = proto::Events { items: (1..=40).map(event).collect() };
        ui.fixture.model.update(cx, |model, cx| {
            model.events.set_helper(Some(&events));
            cx.notify();
        });
        frame(&ui, cx);
        let event = |n: usize, ui: &Ui, cx: &mut TestAppContext| ui.act(cx, |window, _| window.try_find(("event", n)).map(|found| found.bounds()));
        open("events-entry", &ui, cx);
        ui.act(cx, |window, cx| window.scroll(("event", 0usize), ScrollDelta::Pixels(point(px(0.), px(-200.))), cx));
        frame(&ui, cx);
        let rest = event(6, &ui, cx).unwrap();
        ui.press("escape", cx);
        frame(&ui, cx);
        assert_eq!(event(6, &ui, cx), Some(rest));
        ui.act(cx, |window, cx| window.click(("event", 6usize), cx));
        assert!(!ui.has_dialog(cx));
        pass(130, &ui, cx);
        pass(16, &ui, cx);
        assert_eq!(event(6, &ui, cx), None);
    }
}
