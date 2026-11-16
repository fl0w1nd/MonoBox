//! The core's failure, shown over every page.

use app_state::helper::Connection;
use gpui_kit::component::{Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div, px};
use helper_api::proto::{self, CoreState};

use super::MainView;
use super::details::{self, Details};
use super::widgets::{Pressable, action_button, card_shadow};
use crate::assets::AppIcon;
use crate::model::Model;

/// The banner over every page while the core is `Fatal` (a failed start or a crash) or an error is
/// unacknowledged: what went wrong, on one line; the details open in a dialog, closing it
/// acknowledges the error.
pub fn banner(model: &Entity<Model>, m: &Model, theme: &Theme, cx: &Context<MainView>) -> Option<impl IntoElement> {
    let Connection::Connected { status, .. } = &m.connection else { return None };
    let details = details(status)?;
    let danger = theme.danger;
    let dismiss = model.clone();
    let model = model.clone();
    let open = details.clone();
    Some(
        h_flex()
            .id("core-failure")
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
            .child(
                action_button("core-failure-details", cx)
                    .label("详情")
                    .on_click(move |_, window, cx| details::open(model.clone(), open.clone(), window, cx)),
            )
            .child(
                div()
                    .id("core-failure-close")
                    .role(Role::Button)
                    .aria_label("关闭")
                    .flex_shrink_0()
                    .p_1()
                    .rounded_sm()
                    .pressable(theme)
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.foreground.opacity(0.08)))
                    .on_click(move |_, _, cx| dismiss.update(cx, |m, cx| m.dismiss_failure(cx)))
                    .child(Icon::new(AppIcon::Close).size(px(14.))),
            ),
    )
}

/// What went wrong last, if anything: a crash, a failed start, a config that failed the check.
fn details(status: &proto::Status) -> Option<Details> {
    let fatal = status.state() == CoreState::Fatal;
    if !fatal && status.last_error.is_empty() {
        return None;
    }
    // Only a failure of this generation's process has its stderr there.
    let log = status.last_exit.as_ref().filter(|_| fatal).map(|e| e.stderr_tail.trim()).filter(|tail| !tail.is_empty());
    Some(Details {
        title: app_state::helper::fatal_text(status).into(),
        reason: status.last_error.clone().into(),
        log: log.map(|tail| tail.to_owned().into()),
        logs: app_state::events::Logs::Helper,
    })
}
