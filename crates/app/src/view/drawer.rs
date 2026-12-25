use std::time::Duration;

use gpui_kit::TestSupportExt as _;
use gpui_kit::base::motion::{Easing, Presence, Transition};
use gpui_kit::base::{Sheet, TextSelection};
use gpui_kit::component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyView, App, AppContext, Context, Empty, Entity, FocusHandle, FontWeight, Global, InteractiveElement, IntoElement, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, Subscription, WeakEntity, WeakFocusHandle, Window, WindowControlArea, div, px,
};

use super::widgets::{hairline, quiet_button};
use crate::assets::AppIcon;

const MIN_WIDTH: f32 = 360.;
const MAX_WIDTH: f32 = 560.;
const WIDTH_FACTOR: f32 = 0.4;
pub const PADDING_X: f32 = 16.;
const SHADOW_REACH: f32 = 40.;
const SLIDE_IN: Duration = Duration::from_millis(300);
const SLIDE_OUT: Duration = Duration::from_millis(200);
const GLIDE: Easing = Easing::CubicBezier { x1: 0.32, y1: 0.72, x2: 0., y2: 1. };

fn width(window: &Window) -> f32 {
    (f32::from(window.viewport_size().width) * WIDTH_FACTOR).clamp(MIN_WIDTH, MAX_WIDTH)
}

pub fn content_width(window: &Window) -> f32 {
    width(window) - 2. * PADDING_X
}

pub fn open(title: impl Into<SharedString>, content: impl Into<AnyView>, window: &mut Window, cx: &mut App) {
    let (title, content) = (title.into(), content.into());
    if let Some(drawer) = drawer(cx) {
        drawer.update(cx, |drawer, cx| drawer.open(title, content, window, cx));
    }
}

pub fn close(window: &mut Window, cx: &mut App) {
    if let Some(drawer) = drawer(cx) {
        drawer.update(cx, |drawer, cx| drawer.close(window, cx));
    }
}

pub fn on_close(handler: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    if let Some(drawer) = drawer(cx) {
        drawer.update(cx, |drawer, _| {
            if let Some(shown) = &mut drawer.shown {
                shown.on_close = Some(Box::new(handler));
            }
        });
    }
}

#[cfg(test)]
pub fn is_open(cx: &App) -> bool {
    drawer(cx).is_some_and(|drawer| drawer.read(cx).shown.as_ref().is_some_and(|shown| shown.stage != Stage::Closing))
}

struct Current(WeakEntity<Drawer>);

impl Global for Current {}

fn drawer(cx: &App) -> Option<Entity<Drawer>> {
    cx.try_global::<Current>()?.0.upgrade()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Placed,
    Open,
    Closing,
}

struct Shown {
    title: SharedString,
    content: AnyView,
    stage: Stage,
    focus: FocusHandle,
    panel: FocusHandle,
    opener: Option<WeakFocusHandle>,
    on_close: Option<OnClose>,
}

type OnClose = Box<dyn FnOnce(&mut App)>;

pub struct Drawer {
    shown: Option<Shown>,
    _focus_lost: Subscription,
}

impl Drawer {
    pub fn install(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let drawer = cx.new(|cx| Self { shown: None, _focus_lost: cx.on_focus_lost(window, Self::keep_focus) });
        cx.set_global(Current(drawer.downgrade()));
        drawer
    }

    fn open(&mut self, title: SharedString, content: AnyView, window: &mut Window, cx: &mut Context<Self>) {
        let replaced = self.shown.take();
        let stage = if replaced.is_some() || cx.reduce_motion() { Stage::Open } else { Stage::Placed };
        let opener = match replaced {
            Some(Shown { stage: Stage::Placed | Stage::Open, opener, .. }) => opener,
            _ => window.focused(cx).map(|focus| focus.downgrade()),
        };
        let (focus, panel) = (cx.focus_handle(), cx.focus_handle());
        focus.focus(window, cx);
        TextSelection::clear(window, cx);
        self.shown = Some(Shown { title, content, stage, focus, panel, opener, on_close: None });
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.shown.as_mut().filter(|shown| shown.stage != Stage::Closing) else { return };
        shown.stage = Stage::Closing;
        let on_close = shown.on_close.take();
        if shown.focus.contains_focused(window, cx) {
            match shown.opener.take().and_then(|opener| opener.upgrade()).filter(|opener| opener.is_rendered(window)) {
                Some(opener) => opener.focus(window, cx),
                None => window.blur(cx),
            }
        }
        if cx.reduce_motion() {
            self.shown = None;
        }
        TextSelection::clear(window, cx);
        if let Some(on_close) = on_close {
            on_close(cx);
        }
        cx.notify();
    }

    fn keep_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.shown.as_ref().filter(|shown| shown.stage != Stage::Closing) else { return };
        if window.has_active_dialog(cx) {
            return;
        }
        let kept = window.focus_lost_restore_target(cx).filter(|target| shown.focus.contains(target, window)).unwrap_or_else(|| shown.focus.clone());
        window.focus(&kept, cx);
        // GPUI does not redraw for focus moved by a focus-lost listener.
        window.defer(cx, |window, _| window.refresh());
    }

    fn progress(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<f32> {
        let shown = self.shown.as_mut()?;
        if shown.stage == Stage::Placed {
            shown.stage = Stage::Open;
            window.request_animation_frame();
            return Some(0.);
        }
        let present = shown.stage == Stage::Open;
        let transition = Transition::new(if present { SLIDE_IN } else { SLIDE_OUT }).easing(GLIDE);
        let sample = Presence::new("drawer", present).transition(transition).sample(window, cx);
        if !sample.should_render() {
            self.shown = None;
            return None;
        }
        Some(sample.progress.clamp(0., 1.))
    }
}

impl Render for Drawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(progress) = self.progress(window, cx) else { return Empty.into_any_element() };
        let Some(shown) = &self.shown else { return Empty.into_any_element() };
        let theme = cx.theme();
        let (viewport, top, width) = (window.viewport_size(), theme.sheet.margin_top, px(width(window)));
        let modal = shown.stage != Stage::Closing;
        let left = window.pixel_snap(viewport.width - width + (width + px(SHADOW_REACH)) * (1. - progress));
        let overlay = div()
            .absolute()
            .top_0()
            .left_0()
            .w(viewport.width)
            .h(viewport.height)
            .bg(theme.overlay.opacity(progress))
            .when(modal, |el| el.window_control_area(WindowControlArea::Drag).occlude());
        let header = h_flex()
            .flex_shrink_0()
            .pl_4()
            .pr_3()
            .py_2()
            .child(div().flex_1().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(shown.title.clone()))
            .child(
                quiet_button("drawer-close", cx)
                    .small()
                    .icon(AppIcon::Close)
                    .accessibility_label("关闭")
                    .on_click(cx.listener(|this, _, window, cx| this.close(window, cx))),
            );
        let surface = v_flex()
            .id("sheet-content")
            .test_support()
            .absolute()
            .top(top)
            .left(left)
            .w(width)
            .h(viewport.height - top)
            .occlude()
            .track_focus(&shown.panel)
            .role(Role::Dialog)
            .aria_label(shown.title.clone())
            .when(modal, |el| el.a11y_synthetic_children(|builder| builder.parent_node().set_modal()))
            .bg(theme.background)
            .border_l_1()
            .border_color(hairline(theme))
            .shadow_xl()
            .child(header)
            .child(div().flex_1().min_h_0().overflow_hidden().child(shown.content.clone()))
            .when(!modal, |el| el.child(div().absolute().inset_0().occlude()));
        let this = cx.weak_entity();
        Sheet::new(cx)
            .focus_handle(shown.focus.clone())
            .overlay_interactive(modal)
            .dismiss_before_y(top)
            .request_close(move |window, cx| {
                this.update(cx, |this, cx| this.close(window, cx)).ok();
            })
            .overlay(overlay)
            .surface(surface)
            .when(!modal, |sheet| sheet.w(px(0.)).h(px(0.)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    struct Body(FocusHandle);

    impl Render for Body {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().id("body").test_support().track_focus(&self.0).size_full()
        }
    }

    fn open_body(ui: &Ui, cx: &mut TestAppContext) -> Entity<Body> {
        ui.act(cx, |window, cx| {
            let body = cx.new(|cx| Body(cx.focus_handle()));
            open("标题", body.clone(), window, cx);
            body
        })
    }

    fn left(ui: &Ui, cx: &mut TestAppContext) -> Option<f32> {
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.try_find("sheet-content").map(|panel| f32::from(panel.bounds().left()))
        })
    }

    fn pass(millis: u64, ui: &Ui, cx: &mut TestAppContext) -> Option<f32> {
        cx.executor().advance_clock(Duration::from_millis(millis));
        left(ui, cx)
    }

    fn settle(ui: &Ui, cx: &mut TestAppContext) {
        left(ui, cx);
        left(ui, cx);
        assert_eq!(pass(400, ui, cx), Some(744.));
    }

    async fn moving(cx: &mut TestAppContext) -> Ui {
        let ui = Ui::open(cx).await;
        cx.update(|cx| cx.set_reduce_motion(false));
        ui
    }

    #[gpui_kit::test]
    async fn it_slides_in_by_its_whole_width_and_out_again(cx: &mut TestAppContext) {
        let ui = moving(cx).await;
        let body = open_body(&ui, cx).downgrade();
        assert!(left(&ui, cx).unwrap() > 1000.);
        left(&ui, cx);
        let half = pass(60, &ui, cx).unwrap();
        assert!(half < 1240. && half > 744., "{half}");
        assert_eq!(pass(400, &ui, cx), Some(744.));
        ui.press("escape", cx);
        assert!(!cx.update(|cx| is_open(cx)));
        let leaving = pass(60, &ui, cx).unwrap();
        assert!(leaving > 744., "{leaving}");
        assert!(body.upgrade().is_some());
        assert_eq!(pass(400, &ui, cx), None);
        cx.run_until_parked();
        assert!(body.upgrade().is_none());
    }

    #[gpui_kit::test]
    async fn opening_while_it_leaves_turns_it_back_from_where_it_is(cx: &mut TestAppContext) {
        let ui = moving(cx).await;
        open_body(&ui, cx);
        settle(&ui, cx);
        ui.act(cx, close);
        left(&ui, cx);
        let leaving = pass(50, &ui, cx).unwrap();
        let next = open_body(&ui, cx);
        let turned = left(&ui, cx).unwrap();
        assert!((turned - leaving).abs() < 1., "{leaving} {turned}");
        assert_eq!(pass(400, &ui, cx), Some(744.));
        assert!(cx.update(|cx| is_open(cx)));
        drop(next);
    }

    #[gpui_kit::test]
    async fn the_page_takes_clicks_and_focus_while_it_leaves(cx: &mut TestAppContext) {
        let ui = moving(cx).await;
        open_body(&ui, cx);
        settle(&ui, cx);
        ui.act(cx, close);
        left(&ui, cx);
        ui.act(cx, |window, cx| window.within("sidebar-nav").click(Page::Logs.title(), cx));
        assert!(ui.view.read_with(cx, |view, _| view.page == Page::Logs));
        assert_eq!(pass(400, &ui, cx), None);
    }

    #[gpui_kit::test]
    async fn closing_it_under_a_dialog_leaves_the_dialog_its_focus(cx: &mut TestAppContext) {
        let ui = moving(cx).await;
        let body = open_body(&ui, cx);
        settle(&ui, cx);
        ui.act(cx, |window, cx| {
            body.read(cx).0.clone().focus(window, cx);
            window.open_alert_dialog(cx, |alert, _, _| alert.title("对话框"));
        });
        pass(400, &ui, cx);
        ui.act(cx, close);
        assert_eq!(pass(400, &ui, cx), None);
        ui.press("escape", cx);
        assert!(!ui.has_dialog(cx));
    }

    #[gpui_kit::test]
    async fn focus_returns_to_what_opened_it(cx: &mut TestAppContext) {
        let ui = moving(cx).await;
        let opener = ui.view.read_with(cx, |view, _| view.page_focus.clone());
        ui.act(cx, |window, cx| opener.focus(window, cx));
        open_body(&ui, cx);
        settle(&ui, cx);
        assert!(!ui.act(cx, |window, _| opener.is_focused(window)));
        ui.press("escape", cx);
        assert!(ui.act(cx, |window, _| opener.is_focused(window)));
    }
}
