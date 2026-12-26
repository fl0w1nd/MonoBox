#[cfg(target_os = "macos")]
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Selectable};
use gpui_kit::prelude::FluentBuilder;
#[cfg(target_os = "macos")]
use gpui_kit::{Bounds, InteractiveElement, MouseButton, canvas, point};
use gpui_kit::{
    Action, Anchor, App, DismissEvent, Div, ElementId, Entity, FocusHandle, Focusable, IntoElement, ParentElement, Pixels, RenderOnce, SharedString, Stateful, Styled,
    Subscription, Window, div, px,
};

use super::motion::popped;
#[cfg(target_os = "macos")]
use super::native_menu;
use super::popover::{Popover, Shown};
use super::press::PressButton;
use crate::assets::AppIcon;

const GAP: f32 = 4.;

type Build = Rc<dyn Fn(Items, &mut App) -> Items>;
type Run = Box<dyn Fn(&mut Window, &mut App)>;

#[derive(Default)]
pub struct Items {
    pub(super) entries: Vec<Entry>,
    pub(super) focus: Option<FocusHandle>,
    min_width: Option<Pixels>,
    scrollable: bool,
}

pub(super) enum Entry {
    Separator,
    Item(MenuItem),
}

pub struct MenuItem {
    pub(super) label: SharedString,
    pub(super) icon: Option<AppIcon>,
    pub(super) disabled: bool,
    pub(super) checked: bool,
    pub(super) command: Command,
}

pub(super) enum Command {
    Run(Run),
    Action(Box<dyn Action>),
}

impl Items {
    pub fn min_w(mut self, width: Pixels) -> Self {
        self.min_width = Some(width);
        self
    }

    pub fn scrollable(mut self) -> Self {
        self.scrollable = true;
        self
    }

    pub fn focus(mut self, focus: FocusHandle) -> Self {
        self.focus = Some(focus);
        self
    }

    pub fn item(mut self, item: MenuItem) -> Self {
        self.entries.push(Entry::Item(item));
        self
    }

    pub fn separator(mut self) -> Self {
        if matches!(self.entries.last(), Some(Entry::Item(_))) {
            self.entries.push(Entry::Separator);
        }
        self
    }

    fn popup(self, menu: PopupMenu) -> PopupMenu {
        let menu = menu
            .when_some(self.min_width, |menu, width| menu.min_w(width))
            .when(self.scrollable, |menu| menu.scrollable(true))
            .when_some(self.focus, |menu, focus| menu.action_context(focus));
        self.entries.into_iter().fold(menu, |menu, entry| match entry {
            Entry::Separator => menu.separator(),
            Entry::Item(item) => menu.item(item.popup()),
        })
    }
}

impl FluentBuilder for Items {}

impl MenuItem {
    pub fn new(label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self::with_command(label, Command::Run(Box::new(run)))
    }

    pub fn action(label: impl Into<SharedString>, action: impl Action) -> Self {
        Self::with_command(label, Command::Action(Box::new(action)))
    }

    fn with_command(label: impl Into<SharedString>, command: Command) -> Self {
        Self { label: label.into(), icon: None, disabled: false, checked: false, command }
    }

    pub fn icon(mut self, icon: AppIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    fn popup(self) -> PopupMenuItem {
        let item = PopupMenuItem::new(self.label).disabled(self.disabled).checked(self.checked).when_some(self.icon, |item, icon| item.icon(Icon::new(icon)));
        match self.command {
            Command::Run(run) => item.on_click(move |_, window, cx| run(window, cx)),
            Command::Action(action) => item.action(action),
        }
    }
}

#[derive(IntoElement)]
pub struct Menu {
    id: ElementId,
    trigger: PressButton,
    anchor: Anchor,
    build: Build,
}

impl Menu {
    pub fn new(id: ElementId, trigger: PressButton, anchor: Anchor, build: impl Fn(Items, &mut App) -> Items + 'static) -> Self {
        Self { id, trigger, anchor, build: Rc::new(build) }
    }
}

impl RenderOnce for Menu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        if native_menu::view(window).is_some() {
            return self.native(window, cx).into_any_element();
        }
        self.drawn(window, cx).into_any_element()
    }
}

impl Menu {
    #[cfg(target_os = "macos")]
    fn native(self, window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
        let Self { id, trigger, build, .. } = self;
        let open = window.use_keyed_state((id, "open"), cx, |_, _| false);
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let placed = bounds.clone();
        let shown = *open.read(cx);
        let trigger = trigger.open(shown).on_click(move |_, window, cx| {
            let at = bounds.get().bottom_left() + point(px(0.), px(GAP));
            let set_open = |open: &Entity<bool>, value, cx: &mut App| {
                open.update(cx, |open, cx| {
                    *open = value;
                    cx.notify();
                })
            };
            set_open(&open, true, cx);
            let (items, open) = (build(Items::default(), cx), open.clone());
            native_menu::show(items, at, move |cx| set_open(&open, false, cx), window, cx);
        });
        div().relative().child(trigger).child(canvas(move |bounds, _, _| placed.set(bounds), |_, _, _, _| {}).absolute().inset_0())
    }

    fn drawn(self, window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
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
                    let menu = PopupMenu::build(window, cx, move |menu, _, cx| build(Items::default(), cx).popup(menu));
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

#[cfg(windows)]
pub fn context_menu(area: Stateful<Div>, build: impl Fn(Items, &mut App) -> Items + 'static) -> impl IntoElement {
    use gpui_kit::component::menu::ContextMenuExt;

    area.context_menu(move |menu, _, cx| build(Items::default(), cx).popup(menu))
}

#[cfg(target_os = "macos")]
pub fn context_menu(area: Stateful<Div>, build: impl Fn(Items, &mut App) -> Items + 'static) -> impl IntoElement {
    let build = Rc::new(build);
    area.on_mouse_down(MouseButton::Right, move |event, window, cx| {
        let (build, at) = (build.clone(), event.position);
        window.defer(cx, move |window, cx| native_menu::show(build(Items::default(), cx), at, |_| {}, window, cx));
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Context, Render};

    use super::*;
    use crate::view::drawer;
    use crate::view::test_ui::Ui;
    use crate::view::widgets::quiet_button;

    struct Body(Rc<Cell<usize>>);

    impl Render for Body {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let picked = self.0.clone();
            div().size_full().child(quiet_button("more", cx).label("更多").menu(Anchor::TopLeft, move |menu, _| {
                let picked = picked.clone();
                menu.item(MenuItem::new("条目", move |_, _| picked.set(picked.get() + 1)))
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
