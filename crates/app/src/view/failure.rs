use app_state::helper::Connection;
use gpui_kit::component::{Icon, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{App, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, Stateful, StatefulInteractiveElement, Styled, Window, div, px};
use helper_api::proto::{self, CoreState};

use super::MainView;
use super::details::{self, Details, LogSource};
use super::network::Section;
use super::press::PressButton;
use super::widgets::{action_button, card_shadow, quiet_button};
use crate::assets::AppIcon;
use crate::model::Model;

pub fn banner(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &Context<MainView>) -> Option<impl IntoElement> {
    let Connection::Connected { status, .. } = &m.connection else { return None };
    let mut details = details(status)?;
    let ports = unavailable_ports(status);
    if let Some(ports) = &ports {
        details.reason = ports.reason.clone().into();
    }
    Some(
        alert("core-failure", &details, theme)
            .when_some(ports.as_ref().and_then(|p| p.suggestion.clone()), |el, suggestion| {
                el.child(
                    action_button("core-failure-use-ports", cx)
                        .label(suggestion)
                        .on_click(cx.listener(|this, _, _, cx| this.model.update(cx, |m, cx| m.use_suggested_ports(cx)))),
                )
            })
            .when(ports.is_some(), |el| {
                el.child(action_button("core-failure-settings", cx).label("前往设置").on_click(cx.listener(|this, _, window, cx| {
                    this.model.update(cx, |m, cx| m.stop(cx));
                    this.show_network(Section::Basic, window, cx);
                })))
            })
            .child(show_details("core-failure-details", details, model, cx))
            .child(close("core-failure-close", cx, cx.listener(|this, _, _, cx| this.model.update(cx, |m, cx| m.stop(cx))))),
    )
}

pub fn leftover_proxy_banner(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &Context<MainView>) -> Option<impl IntoElement> {
    let details = Details {
        title: "上次运行的系统代理清除失败".into(),
        reason: m.leftover_proxy_error()?.to_owned().into(),
        log: None,
        logs: Some(if cfg!(windows) { LogSource::App } else { LogSource::Helper }),
    };
    Some(
        alert("leftover-proxy", &details, theme)
            .child(show_details("leftover-proxy-details", details, model, cx))
            .child(close("leftover-proxy-close", cx, cx.listener(|this, _, _, cx| this.model.update(cx, |m, cx| m.dismiss_leftover_proxy_error(cx))))),
    )
}

fn alert(id: &'static str, details: &Details, theme: &Theme) -> Stateful<Div> {
    let danger = theme.danger;
    h_flex()
        .id(id)
        .role(Role::Group)
        .aria_label(details.title.clone())
        .px_4()
        .py_3()
        .gap_3()
        .rounded(px(super::widgets::CARD_RADIUS))
        .bg(theme.background.blend(super::widgets::alert_fill(danger)))
        .border_1()
        .border_color(danger.opacity(0.22))
        .shadow(card_shadow(theme))
        .child(div().flex_shrink_0().text_color(danger).child(Icon::new(AppIcon::Warning).size(px(16.))))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(details.title.clone()))
                .when(!details.reason.is_empty(), |el| {
                    let line = details.reason.lines().next().unwrap_or_default().to_owned();
                    el.child(div().text_xs().text_color(theme.muted_foreground).truncate().child(line))
                }),
        )
}

fn show_details(id: &'static str, details: Details, model: &Entity<Model>, cx: &App) -> PressButton {
    let model = model.clone();
    action_button(id, cx).label("详情").on_click(move |_, window, cx| details::open(model.clone(), details.clone(), window, cx))
}

fn close(id: &'static str, cx: &App, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> PressButton {
    quiet_button(id, cx).accessibility_label("关闭").xsmall().icon(Icon::new(AppIcon::Close)).on_click(on_click)
}

fn details(status: &proto::Status) -> Option<Details> {
    if status.state() != CoreState::Failed {
        return None;
    }
    let log = status.last_exit.as_ref().map(|e| e.process_output_excerpt.trim()).filter(|tail| !tail.is_empty());
    let core_ran = status.last_exit.is_some() || status.failure_reason() == proto::FailureReason::ConfigCheckFailed;
    Some(Details {
        title: app_state::helper::failed_text(status).into(),
        reason: status.last_error.clone().into(),
        log: log.map(|tail| tail.to_owned().into()),
        logs: Some(if core_ran { LogSource::Core } else { LogSource::Helper }),
    })
}

struct UnavailablePorts {
    reason: String,
    suggestion: Option<String>,
}

fn unavailable_ports(status: &proto::Status) -> Option<UnavailablePorts> {
    if status.failure_reason() != proto::FailureReason::PortUnavailable || status.unavailable_ports.is_empty() {
        return None;
    }
    let name = |port: &proto::PortUnavailable| match port.kind() {
        proto::PortKind::Api => "API 端口",
        proto::PortKind::Proxy | proto::PortKind::Unspecified => "系统代理端口",
    };
    let ports = &status.unavailable_ports;
    let reason = ports.iter().map(|p| format!("{} {} 不可用", name(p), p.port)).collect::<Vec<_>>().join("，");
    let suggested: Vec<_> = ports.iter().filter_map(|p| p.suggested).map(|p| p.to_string()).collect();
    let suggestion = (!suggested.is_empty()).then(|| format!("改用 {}", suggested.join("、")));
    Some(UnavailablePorts { reason, suggestion })
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::test_ui::Ui;

    fn port(kind: proto::PortKind, port: u32, suggested: Option<u32>) -> proto::PortUnavailable {
        proto::PortUnavailable { kind: kind.into(), port, suggested }
    }

    fn status(reason: proto::FailureReason, ports: Vec<proto::PortUnavailable>) -> proto::Status {
        proto::Status { state: CoreState::Failed.into(), failure_reason: reason.into(), unavailable_ports: ports, ..Default::default() }
    }

    #[test]
    fn unavailable_ports_name_each_port_and_offer_the_suggestions() {
        use proto::{FailureReason as R, PortKind as K};
        let both = unavailable_ports(&status(R::PortUnavailable, vec![port(K::Proxy, 7890, Some(7891)), port(K::Api, 9090, Some(9091))])).unwrap();
        assert_eq!(both.reason, "系统代理端口 7890 不可用，API 端口 9090 不可用");
        assert_eq!(both.suggestion.as_deref(), Some("改用 7891、9091"));
        let partly = unavailable_ports(&status(R::PortUnavailable, vec![port(K::Proxy, 7890, None), port(K::Api, 9090, Some(9091))])).unwrap();
        assert_eq!(partly.suggestion.as_deref(), Some("改用 9091"));
        let none = unavailable_ports(&status(R::PortUnavailable, vec![port(K::Api, 65535, None)])).unwrap();
        assert_eq!((none.reason.as_str(), none.suggestion), ("API 端口 65535 不可用", None));
        assert!(unavailable_ports(&status(R::StartFailed, vec![])).is_none());
    }

    #[test]
    fn details_open_the_log_that_holds_the_cause() {
        use proto::FailureReason as R;
        let source = |status: &proto::Status| details(status).unwrap().logs;
        for reason in [R::PortUnavailable, R::ConfigInvalid, R::StartFailed] {
            assert_eq!(source(&status(reason, vec![])), Some(LogSource::Helper), "{reason:?}");
        }
        assert_eq!(source(&status(R::ConfigCheckFailed, vec![])), Some(LogSource::Core));
        let exited = proto::Status { last_exit: Some(Default::default()), ..status(R::StartFailed, vec![]) };
        assert_eq!(source(&exited), Some(LogSource::Core));
    }

    #[gpui_kit::test]
    async fn a_leftover_proxy_shows_a_banner_and_leaves_the_switch_alone(cx: &mut TestAppContext) {
        let ui = Ui::open(cx).await;
        let shown = |error: &str, cx: &mut TestAppContext| {
            let state = proto::SystemProxyState { leftover_cleanup_error: error.into(), ..Default::default() };
            ui.fixture.model.update(cx, |model, cx| {
                model.proxy = Some(state);
                cx.notify();
            });
            ui.act(cx, |window, cx| {
                window.render_frame(cx);
                window.try_find("leftover-proxy-close").is_some()
            })
        };
        assert!(!shown("", cx));
        assert!(shown("denied", cx));
        assert!(ui.fixture.model.read_with(cx, |model, _| model.system_proxy_problems().is_empty()));
        if !cfg!(windows) {
            ui.act(cx, |window, cx| window.click("leftover-proxy-close", cx));
            for _ in 0..100 {
                ui.fixture.poll(cx);
            }
            assert!(shown("denied", cx));
            assert!(ui.fixture.model.read_with(cx, |model, _| model.message.is_some()));
        }
        ui.act(cx, |window, cx| window.click("leftover-proxy-details", cx));
        assert!(ui.has_dialog(cx));
        assert!(!shown("", cx));
    }
}
