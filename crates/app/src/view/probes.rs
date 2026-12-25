use app_state::Error;
use app_state::core::SessionId;
use app_state::core::dns::{self, QUERY};
use app_state::diagnostics::{LOOKUP_DOMAIN, LOOKUP_SERVERS, Lookup, PING_COUNT, PING_TARGET, Ping, queried_domain};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext, Context, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};

use super::diagnostics::{FIGURE_NARROW, FIGURE_WIDE, NARROW, figure, figure_ink, rows};
use super::dns::RECORD_TYPES;
use super::dns_record::{answers, figures, rules, upstreams};
use super::picker::{Picker, PickerItem};
use super::tools::{action_bar, group, run_button};
use super::widgets::{
    LatencyBar, Pressable as _, RaisedButton as _, Segmented, bad_color, control_hover, failure, good_color, latency_bars, menu_trigger, primary_button, text_input,
};
use super::{Followed, drawer};
use crate::assets::AppIcon;
use crate::model::Model;

const PRESETS_INSET: f32 = 10.;
const QUERY_BUTTON_WIDTH: f32 = 84.;

fn text_or(input: &Entity<InputState>, default: &str, cx: &App) -> String {
    let text = input.read(cx).value();
    let text = text.trim();
    if text.is_empty() { default.to_owned() } else { text.to_owned() }
}

fn field(value: &'static str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).placeholder(value).default_value(value))
}

pub(super) fn preset_trigger(id: impl Into<ElementId>, name: impl Into<SharedString>, open: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(name)
        .size(px(22.))
        .justify_center()
        .rounded(px(6.))
        .text_color(theme.muted_foreground)
        .pressable(theme)
        .cursor_pointer()
        .when(open, |el| el.bg(control_hover(theme)))
        .hover(|s| s.bg(control_hover(theme)))
        .child(Icon::new(AppIcon::CaretUpDown).size(px(13.)))
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Resolver {
    Core,
    System,
    Server,
}

const RESOLVERS: [(Resolver, &str); 3] = [(Resolver::Core, "当前核心"), (Resolver::System, "系统 DNS"), (Resolver::Server, "指定服务器")];

enum Answer {
    Core(Followed<dns::Query>),
    Direct(Followed<Lookup>),
    Refused(Error),
}

pub struct LookupView {
    model: Entity<Model>,
    session: Option<SessionId>,
    resolver: Resolver,
    domain: Entity<InputState>,
    server: Entity<InputState>,
    query_type: SharedString,
    answer: Option<Answer>,
    _submit: [Subscription; 2],
}

impl LookupView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let domain = field(LOOKUP_DOMAIN, window, cx);
        let server = field(LOOKUP_SERVERS[0].1, window, cx);
        let submit = [&domain, &server].map(|input| {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.start(cx),
                    InputEvent::Change => this.clear(cx),
                    _ => {}
                }
            })
        });
        cx.observe(&model, |this, _, cx| {
            this.follow_core(cx);
            cx.notify();
        })
        .detach();
        let session = model.read(cx).runtime.session;
        Self { model, session, resolver: Resolver::System, domain, server, query_type: RECORD_TYPES[0].into(), answer: None, _submit: submit }
    }

    fn core_offered(&self, cx: &App) -> bool {
        let runtime = &self.model.read(cx).runtime;
        runtime.session.is_some() && runtime.supports(QUERY)
    }

    pub fn choose_source(&mut self, cx: &mut Context<Self>) {
        self.set_resolver(if self.core_offered(cx) { Resolver::Core } else { Resolver::System }, cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.answer = None;
        cx.notify();
    }

    fn set_resolver(&mut self, resolver: Resolver, cx: &mut Context<Self>) {
        if self.resolver != resolver {
            self.resolver = resolver;
            self.clear(cx);
        }
    }

    fn follow_core(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let (session, ended) = (m.runtime.session, m.core_ended());
        if self.resolver == Resolver::Core {
            if self.session != session {
                self.answer = None;
            }
            if ended {
                self.set_resolver(Resolver::System, cx);
            }
        }
        self.session = session;
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let domain = text_or(&self.domain, LOOKUP_DOMAIN, cx);
        let m = self.model.read(cx);
        self.answer = Some(match self.resolver {
            Resolver::Core if !self.core_offered(cx) => return,
            Resolver::Core => match queried_domain(&domain) {
                Ok(domain) => Answer::Core(Followed::new(m.query_dns(self.session, domain, self.query_type.to_string()), cx)),
                Err(error) => Answer::Refused(error),
            },
            Resolver::System => Answer::Direct(Followed::new(m.look_up(domain, String::new()), cx)),
            Resolver::Server => Answer::Direct(Followed::new(m.look_up(domain, text_or(&self.server, LOOKUP_SERVERS[0].1, cx)), cx)),
        });
        cx.notify();
    }

    fn running(&self) -> bool {
        match &self.answer {
            Some(Answer::Core(queries)) => queries.get().running,
            Some(Answer::Direct(lookup)) => lookup.get().running,
            Some(Answer::Refused(_)) | None => false,
        }
    }

    fn presets(&self, window: &Window, cx: &Context<Self>) -> Picker {
        let view = cx.entity();
        Picker::new(
            "lookup-servers",
            |open, cx| preset_trigger("lookup-servers-trigger", "选择 DNS 服务器", open, cx),
            move |value: &SharedString, window, cx| {
                view.update(cx, |this, cx| {
                    this.server.update(cx, |server, cx| server.set_value(value.clone(), window, cx));
                    this.clear(cx);
                })
            },
        )
        .anchor(Anchor::TopRight)
        .width(px(drawer::content_width(window) - 2. * PRESETS_INSET))
        .selected(Some(self.server.read(cx).value().trim().to_owned()))
        .items(LOOKUP_SERVERS.into_iter().map(|(protocol, server)| PickerItem::new(server).trailing(protocol, None)))
    }

    fn type_picker(&self, cx: &Context<Self>) -> Picker {
        let view = cx.entity();
        let label = self.query_type.clone();
        Picker::new(
            "lookup-type",
            move |open, cx| menu_trigger("lookup-type-trigger", "记录类型", AppIcon::File, label, open, cx).into_any_element(),
            move |value, _, cx| {
                view.update(cx, |this, cx| {
                    if this.query_type != *value {
                        this.query_type = value.clone();
                        this.clear(cx);
                    }
                })
            },
        )
        .anchor(Anchor::TopRight)
        .width(px(144.))
        .selected(Some(self.query_type.clone()))
        .items(RECORD_TYPES.map(PickerItem::new))
    }

    fn result(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let refused = |error: &Error| failure("查询失败", error, theme).into_any_element();
        match self.answer.as_ref()? {
            Answer::Refused(error) => Some(refused(error)),
            Answer::Core(queries) => {
                match queries.get().answer.as_ref()? {
                    Ok(entry) => Some(
                        v_flex()
                            .gap_4()
                            .child(answers("lookup", entry, theme, cx))
                            .child(figures(entry, theme))
                            .children(rules(entry, theme))
                            .children(upstreams(entry, theme))
                            .into_any_element(),
                    ),
                    Err(error) => Some(refused(error)),
                }
            }
            Answer::Direct(lookup) => {
                let lookup = lookup.get();
                match &lookup.error {
                    Some(error) => Some(refused(error)),
                    None => Some(rows("lookup", &lookup.rows()?, false, window, cx).into_any_element()),
                }
            }
        }
    }
}

impl Render for LookupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let offered = self.core_offered(cx);
        let button = primary_button("lookup-run")
            .flex_shrink_0()
            .w(px(QUERY_BUTTON_WIDTH))
            .icon(Icon::new(AppIcon::Search))
            .label("查询")
            .loading(self.running())
            .disabled_raised(self.resolver == Resolver::Core && !offered)
            .on_click(cx.listener(|this, _, _, cx| this.start(cx)));
        let mono = |input: &Entity<InputState>| text_input(input, cx).font_family(theme.mono_font_family.clone()).text_xs();
        let source = Segmented::new(
            "lookup-source",
            RESOLVERS.map(|(_, label)| label),
            RESOLVERS.iter().position(|(r, _)| *r == self.resolver).unwrap_or(0),
            cx.listener(|this, index: &usize, _, cx| this.set_resolver(RESOLVERS[*index].0, cx)),
        )
        .unavailable((!offered).then_some(0));
        let server = (self.resolver == Resolver::Server).then(|| {
            let presets = div().font_family(theme.font_family.clone()).child(self.presets(window, cx));
            div().pb_3().child(mono(&self.server).suffix(presets).pr_1().aria_label("DNS 服务器"))
        });
        let run = h_flex().flex_shrink_0().gap_2().children((self.resolver == Resolver::Core).then(|| self.type_picker(cx))).child(button);
        v_flex()
            .id("dns-lookup")
            .child(h_flex().pt_1().pb_3().child(source))
            .children(server)
            .child(action_bar(mono(&self.domain).aria_label("域名"), run).pt_0())
            .children(self.result(window, cx))
    }
}

pub struct PingView {
    model: Entity<Model>,
    target: Entity<InputState>,
    ping: Option<Followed<Ping>>,
    _submit: Subscription,
}

impl PingView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let target = field(PING_TARGET, window, cx);
        let submit = cx.subscribe(&target, |this, _, event: &InputEvent, cx| {
            match event {
                InputEvent::PressEnter { .. } => this.start(cx),
                InputEvent::Change => {
                    this.ping = None;
                    cx.notify();
                }
                _ => {}
            }
        });
        Self { model, target, ping: None, _submit: submit }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let target = text_or(&self.target, PING_TARGET, cx);
        let live = self.model.read(cx).ping_host(target);
        self.ping = Some(Followed::new(live, cx));
        cx.notify();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        match &self.ping {
            Some(ping) if ping.get().running => ping.stop(),
            _ => self.start(cx),
        }
        cx.notify();
    }
}

impl Render for PingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ping = self.ping.as_ref().map(|live| live.get().clone()).unwrap_or_default();
        let button = run_button("ping-run", "Ping", ping.running, None, cx, Self::toggle);
        let target = text_input(&self.target, cx).aria_label("目标").disabled(ping.running).font_family(theme.mono_font_family.clone()).text_xs();
        let size = if drawer::content_width(window) < NARROW { FIGURE_NARROW } else { FIGURE_WIDE };
        let figures = ping.figures().into_iter().enumerate().map(|(index, row)| {
            let ink = figure_ink(row.grade, row.value != "—", theme);
            figure(row.label.into(), index > 0, size, theme, |value| value.text_color(ink).child(row.value))
        });
        let bars = ping.replies.iter().map(|reply| {
            let delay = reply.delay().map(|delay| delay.as_secs_f64());
            Some(LatencyBar { delay, color: if delay.is_some() { good_color() } else { bad_color() } })
        });
        let slots = bars.chain(std::iter::repeat_with(|| None)).take(PING_COUNT);
        v_flex()
            .id("ping")
            .child(action_bar(target, button))
            .child(match &ping.error {
                Some(error) => failure("Ping 失败", error, theme).into_any_element(),
                None => v_flex()
                    .gap_2p5()
                    .child(group(theme).py_2p5().child(h_flex().children(figures)))
                    .child(rows("ping", &ping.rows(), false, window, cx))
                    .when(!ping.replies.is_empty(), |el| el.child(group(theme).px_3p5().py_3().child(latency_bars(slots))))
                    .into_any_element(),
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::WindowExt;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Focusable, TestAppContext, point};

    use app_state::core::Snapshot;
    use app_state::helper::Connection;
    use helper_api::proto::{CoreState, Status};

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    fn open(ui: &Ui, entry: &'static str, cx: &mut TestAppContext) {
        ui.show(Page::Tools, cx);
        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            window.click(entry, cx);
        });
        ui.act(cx, |window, cx| window.render_frame(cx));
    }

    #[gpui_kit::test]
    async fn enter_starts_a_lookup_without_a_core(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        ui.act(cx, |window, cx| view.read(cx).domain.focus_handle(cx).focus(window, cx));
        ui.press("enter", cx);
        assert_eq!(view.read_with(cx, |view, _| (view.resolver, view.running())), (Resolver::System, true));
    }

    #[gpui_kit::test]
    async fn a_preset_fills_the_server_and_can_be_edited(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        let server = |cx: &mut TestAppContext| view.read_with(cx, |view, cx| view.server.read(cx).value().to_string());
        let pick = |index: usize, cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| window.click("lookup-servers-trigger", cx));
            ui.act(cx, |window, cx| window.render_frame(cx));
            ui.act(cx, |window, cx| window.click(("pick", index), cx));
            ui.act(cx, |window, cx| window.render_frame(cx));
        };
        view.update(cx, |view, cx| view.set_resolver(Resolver::Server, cx));
        ui.act(cx, |window, cx| window.render_frame(cx));
        assert_eq!(server(cx), LOOKUP_SERVERS[0].1);
        pick(3, cx);
        assert_eq!(server(cx), LOOKUP_SERVERS[3].1);
        ui.act(cx, |window, cx| view.read(cx).server.focus_handle(cx).focus(window, cx));
        ui.press("end", cx);
        ui.input(":5353", cx);
        assert_eq!(server(cx), format!("{}:5353", LOOKUP_SERVERS[3].1));
    }

    fn core(number: u64) -> Snapshot {
        Snapshot { session: Some(SessionId::new(number, number)), capabilities: [QUERY.to_owned()].into(), ..Default::default() }
    }

    fn report(ui: &Ui, connection: Connection, runtime: Snapshot, cx: &mut TestAppContext) {
        ui.fixture.model.update(cx, |model, cx| {
            (model.connection, model.runtime) = (connection, runtime);
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn state(state: CoreState) -> Connection {
        Connection::Connected { status: Box::new(Status { state: state.into(), ..Default::default() }) }
    }

    #[gpui_kit::test]
    async fn the_core_is_asked_when_it_can_answer_as_the_drawer_opens(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        let resolver = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.resolver);
        open(&ui, "open-dns-lookup", cx);
        assert_eq!(resolver(cx), Resolver::System);
        report(&ui, state(CoreState::Running), core(1), cx);
        assert_eq!(resolver(cx), Resolver::System);
        ui.act(cx, |window, cx| window.close_sheet(cx));
        open(&ui, "open-dns-lookup", cx);
        assert_eq!(resolver(cx), Resolver::Core);
        report(&ui, state(CoreState::Running), Snapshot { capabilities: Default::default(), ..core(2) }, cx);
        ui.act(cx, |window, cx| window.close_sheet(cx));
        open(&ui, "open-dns-lookup", cx);
        assert_eq!(resolver(cx), Resolver::System);
    }

    #[gpui_kit::test]
    async fn the_core_stays_chosen_until_it_really_ends(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        report(&ui, state(CoreState::Running), core(1), cx);
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        let shown = |cx: &mut TestAppContext| view.read_with(cx, |view, cx| (view.resolver, view.answer.is_some(), view.core_offered(cx)));
        view.update(cx, |view, cx| view.start(cx));
        assert_eq!(shown(cx), (Resolver::Core, true, true));
        for interrupted in [state(CoreState::Running), state(CoreState::Replacing), state(CoreState::Starting), Connection::Connecting, Connection::Unreachable("reset".into())] {
            report(&ui, interrupted, Snapshot::default(), cx);
            assert_eq!(shown(cx), (Resolver::Core, false, false));
            view.update(cx, |view, cx| view.start(cx));
            assert_eq!(shown(cx), (Resolver::Core, false, false));
        }
        report(&ui, state(CoreState::Running), core(2), cx);
        assert_eq!(shown(cx), (Resolver::Core, false, true));
        for ended in [state(CoreState::Stopped), state(CoreState::Failed)] {
            view.update(cx, |view, cx| view.start(cx));
            report(&ui, ended, Snapshot::default(), cx);
            assert_eq!(shown(cx), (Resolver::System, false, false));
            report(&ui, state(CoreState::Running), core(3), cx);
            assert_eq!(shown(cx), (Resolver::System, false, true));
            view.update(cx, |view, cx| view.set_resolver(Resolver::Core, cx));
        }
    }

    #[gpui_kit::test]
    async fn another_source_keeps_the_domain_and_drops_the_answer(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        view.update(cx, |view, cx| view.start(cx));
        assert!(view.read_with(cx, |view, _| view.running()));
        ui.act(cx, |window, cx| window.within("lookup-source").click(2usize, cx));
        assert_eq!(view.read_with(cx, |view, cx| (view.resolver, view.answer.is_none(), view.domain.read(cx).value().to_string())), (Resolver::Server, true, LOOKUP_DOMAIN.to_owned()));
        ui.act(cx, |window, cx| window.within("lookup-source").click(0usize, cx));
        assert_eq!(view.read_with(cx, |view, _| view.resolver), Resolver::Server);
    }

    #[gpui_kit::test]
    async fn a_changed_question_drops_the_answer_and_ends_the_query(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        report(&ui, state(CoreState::Running), core(1), cx);
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        let (domain, server) = view.read_with(cx, |view, _| (view.domain.clone(), view.server.clone()));
        let asked = |cx: &mut TestAppContext| view.read_with(cx, |view, _| (view.running(), view.answer.is_some()));
        let type_into = |input: &Entity<InputState>, cx: &mut TestAppContext| {
            ui.act(cx, |window, cx| input.focus_handle(cx).focus(window, cx));
            ui.input("x", cx);
        };
        for resolver in [Resolver::Core, Resolver::System, Resolver::Server] {
            view.update(cx, |view, cx| view.set_resolver(resolver, cx));
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                view.update(cx, |view, cx| assert!(view.result(window, cx).is_none()));
            });
            view.update(cx, |view, cx| view.start(cx));
            assert!(asked(cx).1);
            type_into(&domain, cx);
            assert_eq!(asked(cx), (false, false), "{resolver:?}");
        }

        view.update(cx, |view, cx| view.start(cx));
        type_into(&server, cx);
        assert_eq!(asked(cx), (false, false));

        view.update(cx, |view, cx| view.start(cx));
        ui.act(cx, |window, cx| window.click("lookup-servers-trigger", cx));
        ui.act(cx, |window, cx| window.render_frame(cx));
        ui.act(cx, |window, cx| window.click(("pick", 1usize), cx));
        assert_eq!(asked(cx), (false, false));
        assert_eq!(server.read_with(cx, |server, _| server.value().to_string()), LOOKUP_SERVERS[1].1);
    }

    #[gpui_kit::test]
    async fn a_click_on_blank_space_leaves_the_field_and_escape_still_closes_the_drawer(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-dns-lookup", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).lookup.clone());
        let focused = |cx: &mut TestAppContext| ui.act(cx, |window, cx| view.read(cx).domain.focus_handle(cx).contains_focused(window, cx));
        for y in [14., 600.] {
            ui.act(cx, |window, cx| view.read(cx).domain.focus_handle(cx).focus(window, cx));
            assert!(focused(cx));
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                window.click_at("sheet-content", point(px(200.), px(y)), cx);
            });
            assert!(!focused(cx), "{y}");
        }
        ui.press("escape", cx);
        assert!(!ui.act(cx, |window, cx| window.has_active_sheet(cx)));
    }

    #[gpui_kit::test]
    async fn a_ping_goes_on_after_the_drawer_closes_until_it_is_stopped(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        open(&ui, "open-ping", cx);
        let view = ui.view.read_with(cx, |view, cx| view.tools.read(cx).ping.clone());
        let running = |cx: &mut TestAppContext| view.read_with(cx, |view, _| view.ping.as_ref().is_some_and(|live| live.get().running));
        ui.act(cx, |window, cx| window.click("ping-run", cx));
        assert!(running(cx));
        ui.act(cx, |window, cx| window.close_sheet(cx));
        assert!(running(cx));
        open(&ui, "open-ping", cx);
        ui.act(cx, |window, cx| window.click("ping-run", cx));
        assert!(!running(cx));
        assert!(view.read_with(cx, |view, _| view.ping.is_some()));

        ui.act(cx, |window, cx| {
            window.render_frame(cx);
            view.read(cx).target.focus_handle(cx).focus(window, cx);
        });
        ui.press("secondary-a", cx);
        ui.input("127.0.0.1", cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.target.read(cx).value(), "127.0.0.1");
            assert!(view.ping.is_none());
        });
        ui.press("enter", cx);
        assert!(running(cx));
    }
}
