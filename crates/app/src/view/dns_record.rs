use std::sync::Arc;

use app_state::core::SessionId;
use app_state::core::dns::{self, Answer, Entry, Outcome, Queries, Status, Upstream, timed_out};
use app_state::diagnostics::Row;
use app_state::format;
use gpui_kit::component::{ActiveTheme, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, App, Context, Div, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::Followed;
use super::diagnostics::{FIGURE_WIDE, figure, rows};
use super::tools::group;
use super::widgets::{RaisedButton as _, action_button, alert_fill, copy_button, failure, hairline, quiet_ink, secondary_ink, tabular};
use crate::model::Model;

const NO_RECORDS: &str = "无记录";
const TIMED_OUT: &str = "查询超时";

pub(super) fn summary(entry: &Entry) -> String {
    match entry.outcome() {
        Outcome::Answered => {
            let shown = entry.answers.iter().find(|a| a.kind.as_deref().is_none_or(|kind| kind == entry.query_type)).unwrap_or(&entry.answers[0]);
            match entry.answers.len() - 1 {
                0 => shown.value.clone(),
                more => format!("{} +{more}", shown.value),
            }
        }
        Outcome::NoRecords => NO_RECORDS.into(),
        Outcome::Rcode(rcode) => rcode,
        Outcome::Rejected => Status::Rejected.text().into(),
        Outcome::TimedOut => TIMED_OUT.into(),
        Outcome::Failed => entry.error.clone(),
    }
}

pub(super) fn server(entry: &Entry) -> String {
    if entry.cached() { Status::Cached.text().into() } else { entry.servers().join(", ") }
}

pub(super) fn types(entry: &Entry) -> String {
    if entry.query_type.is_empty() { "—".into() } else { entry.query_type.replace(',', ", ") }
}

fn rcode_text(rcode: &str) -> Option<&'static str> {
    match rcode {
        "NXDOMAIN" => Some("域名不存在"),
        "SERVFAIL" => Some("服务器查询失败"),
        "REFUSED" => Some("服务器拒绝查询"),
        _ => None,
    }
}

fn title(text: &'static str, theme: &Theme) -> Div {
    h_flex().h(px(22.)).gap_2().child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(quiet_ink(theme)).child(text))
}

fn section(text: &'static str, body: impl IntoElement, theme: &Theme) -> Div {
    v_flex().gap_1p5().child(title(text, theme)).child(body)
}

fn answer_text(answers: &[Answer]) -> String {
    answers.iter().map(|a| a.value.as_str()).collect::<Vec<_>>().join("\n")
}

fn answer_row(key: &str, index: usize, answer: &Answer, theme: &Theme, cx: &App) -> impl IntoElement {
    let id = SharedString::from(format!("{key}-answer-{index}"));
    h_flex()
        .id(id.clone())
        .group(id.clone())
        .items_start()
        .min_h(px(30.))
        .pl(px(14.))
        .pr_1p5()
        .py(px(5.))
        .gap_2()
        .hover(|s| s.bg(super::widgets::control_hover(theme)))
        .children(answer.kind.clone().map(|kind| div().flex_shrink_0().w(px(48.)).text_xs().line_height(px(20.)).text_color(quiet_ink(theme)).child(kind)))
        .child(div().flex_1().min_w_0().text_size(px(12.5)).line_height(px(20.)).font_family(theme.mono_font_family.clone()).child(answer.value.clone()))
        .child(
            div()
                .flex_shrink_0()
                .opacity(0.)
                .group_hover(id.clone(), |s| s.opacity(1.))
                .child(copy_button(format!("copy-{id}"), answer.value.clone(), cx).tooltip("复制").accessibility_label(format!("复制 {}", answer.value))),
        )
}

pub(super) fn answers(key: &str, entry: &Entry, theme: &Theme, cx: &App) -> Div {
    let note = |text: String, detail: Option<&str>| {
        group(theme).px(px(14.)).py_2().text_size(px(13.)).child(text).children(detail.map(|detail| div().text_xs().text_color(quiet_ink(theme)).child(detail.to_owned()))).into_any_element()
    };
    let broken = |label: &'static str| {
        v_flex()
            .relative()
            .p_3()
            .pr_10()
            .gap_1()
            .rounded(px(super::widgets::TILE_RADIUS))
            .bg(alert_fill(theme.danger))
            .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.danger).child(label))
            .child(div().text_xs().font_family(theme.mono_font_family.clone()).child(entry.error.clone()))
            .child(div().absolute().top_1p5().right_1p5().child(copy_button(format!("{key}-copy-error"), entry.error.clone(), cx).tooltip("复制错误").accessibility_label("复制错误")))
            .into_any_element()
    };
    let outcome = match entry.outcome() {
        Outcome::Answered => None,
        Outcome::NoRecords => Some(note(NO_RECORDS.into(), None)),
        Outcome::Rcode(rcode) => {
            let text = rcode_text(&rcode);
            Some(note(rcode, text))
        }
        Outcome::Rejected => Some(note(Status::Rejected.text().into(), Some(entry.error.as_str()).filter(|e| !e.is_empty()))),
        Outcome::TimedOut => Some(broken(TIMED_OUT)),
        Outcome::Failed => Some(broken("查询失败")),
    };
    let records = (!entry.answers.is_empty()).then(|| group(theme).py_1().children(entry.answers.iter().enumerate().map(|(i, a)| answer_row(key, i, a, theme, cx))));
    let several = entry.answers.len() > 1;
    v_flex()
        .gap_1p5()
        .child(
            title("应答", theme)
                .child(div().flex_1())
                .when(entry.ttl > 0, |el| el.child(div().text_xs().font_features(tabular()).text_color(quiet_ink(theme)).child(format!("TTL {} s", entry.ttl))))
                .when(several, |el| el.child(copy_button(format!("{key}-copy-answers"), answer_text(&entry.answers), cx).tooltip("复制全部应答").accessibility_label("复制全部应答"))),
        )
        .children(outcome)
        .children(records)
}

pub(super) fn figures(entry: &Entry, theme: &Theme) -> Div {
    let figures = [
        ("耗时", format::short_duration(entry.duration)),
        ("状态", entry.status.map(Status::text).unwrap_or_default().to_owned()),
        ("响应码", entry.rcode.clone()),
    ];
    let shown = figures.into_iter().filter(|(_, value)| !value.is_empty()).enumerate();
    group(theme).py_2p5().child(h_flex().children(shown.map(|(i, (label, value))| figure(label.into(), i > 0, FIGURE_WIDE, theme, |el| el.child(value)))))
}

fn origin(entry: &Entry, window: &Window, cx: &App) -> Div {
    let process = if entry.process == entry.process_name() { String::new() } else { entry.process.clone() };
    let facts = [
        ("进程", entry.process_name().to_owned()),
        ("进程路径", process),
        ("入站", format::labelled(&entry.inbound, &entry.inbound_type)),
        ("来源地址", entry.source.clone()),
        ("用户", entry.user.clone()),
        ("查询方式", entry.method.map(|m| m.text().to_owned()).unwrap_or_default()),
        ("目标", entry.destination.clone()),
        ("出站", entry.outbound.clone()),
    ];
    let facts: Vec<Row> = facts.into_iter().filter(|(_, value)| !value.is_empty()).map(|(label, value)| Row::new(label, value, None)).collect();
    section("请求来源", rows("dns-origin", &facts, false, window, cx), cx.theme())
}

fn entries(items: impl IntoIterator<Item = Div>, theme: &Theme) -> Div {
    group(theme).children(items.into_iter().enumerate().map(|(i, item)| item.px(px(14.)).py_2().gap_0p5().text_xs().when(i > 0, |el| el.border_t_1().border_color(hairline(theme)))))
}

pub(super) fn rules(entry: &Entry, theme: &Theme) -> Option<Div> {
    if entry.rules.is_empty() {
        return None;
    }
    let mono = theme.mono_font_family.clone();
    let items = entry.rules.iter().map(|rule| {
        h_flex()
            .items_start()
            .child(div().flex_shrink_0().w(px(36.)).text_color(quiet_ink(theme)).font_features(tabular()).child(format!("#{}", rule.index)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .when(!rule.rule.is_empty(), |el| el.child(div().font_family(mono.clone()).child(rule.rule.clone())))
                    .child(div().font_family(mono.clone()).text_color(secondary_ink(theme)).child(format!("→ {}", rule.action.replace('\t', " ")))),
            )
    });
    Some(section("命中规则", entries(items, theme), theme))
}

fn reply(upstream: &Upstream, repeated: bool) -> String {
    if repeated {
        String::new()
    } else if !upstream.answers.is_empty() {
        answer_text(&upstream.answers)
    } else if upstream.error.is_empty() && upstream.rcode == "NOERROR" {
        NO_RECORDS.into()
    } else {
        String::new()
    }
}

fn received(upstream: &Upstream) -> String {
    let duration = format::short_duration(upstream.duration);
    if upstream.rcode.is_empty() { duration } else { format!("{} · {duration}", upstream.rcode) }
}

fn upstream(upstream: &Upstream, several_types: bool, repeated: bool, theme: &Theme) -> Div {
    let muted = quiet_ink(theme);
    let mono = theme.mono_font_family.clone();
    let through = (!upstream.detour.is_empty()).then(|| format!("经由 {}", upstream.detour));
    let route = [Some(upstream.address.clone()).filter(|a| !a.is_empty()), through].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let kind = (!upstream.address.starts_with(&format!("{}://", upstream.kind))).then(|| upstream.kind.to_uppercase());
    let kind = [several_types.then(|| upstream.query_type.clone()), kind].into_iter().flatten().collect::<Vec<_>>().join(" · ");
    let error = if timed_out(&upstream.error) { format!("{TIMED_OUT}：{}", upstream.error) } else { upstream.error.clone() };
    let reply = reply(upstream, repeated);
    v_flex()
        .child(
            h_flex()
                .gap_2()
                .child(div().min_w_0().truncate().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(upstream.server.clone()))
                .child(div().flex_shrink_0().text_color(muted).child(kind))
                .child(div().flex_1())
                .child(div().flex_shrink_0().font_features(tabular()).text_color(secondary_ink(theme)).child(received(upstream))),
        )
        .when(!route.is_empty(), |el| el.child(div().text_color(muted).font_family(mono.clone()).child(route)))
        .when(!reply.is_empty(), |el| el.child(div().font_family(mono.clone()).child(reply)))
        .when(!error.is_empty(), |el| el.child(div().text_color(theme.danger).child(error)))
        .when(upstream.rejected, |el| el.child(div().text_color(theme.warning).child("应答被拒绝")))
}

pub(super) fn upstreams(entry: &Entry, theme: &Theme) -> Option<Div> {
    let several = entry.query_type.contains(',') || entry.upstreams.iter().any(|u| u.query_type != entry.query_type);
    let repeated = matches!(&entry.upstreams[..], [only] if only.answers == entry.answers);
    (!entry.upstreams.is_empty()).then(|| section("上游交换", entries(entry.upstreams.iter().map(|u| upstream(u, several, repeated, theme)), theme), theme))
}

pub(super) struct RecordView {
    model: Entity<Model>,
    session: Option<SessionId>,
    entry: Arc<Entry>,
    queries: Option<Followed<Queries>>,
}

impl RecordView {
    pub fn new(model: Entity<Model>, session: Option<SessionId>, entry: Arc<Entry>, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self { model, session, entry, queries: None }
    }

    fn query_again(&mut self, cx: &mut Context<Self>) {
        let live = self.model.read(cx).query_dns(self.session, self.entry.domain.clone(), self.entry.query_types());
        self.queries = Some(Followed::new(live, cx));
        cx.notify();
    }

    fn result(&self, queries: &Queries, theme: &Theme, cx: &App) -> Option<impl IntoElement + use<>> {
        let several = queries.replies.len() > 1;
        let replies: Vec<AnyElement> = queries
            .replies
            .iter()
            .filter_map(|reply| {
                let result = reply.result.as_ref()?;
                let key = format!("again-{}", reply.query_type);
                let body = match result {
                    Ok(entry) => v_flex().gap_2().child(answers(&key, entry, theme, cx)).child(figures(entry, theme)).into_any_element(),
                    Err(error) => failure("查询失败", error, theme).into_any_element(),
                };
                let label = several.then(|| div().text_xs().font_weight(FontWeight::MEDIUM).child(reply.query_type.clone()));
                Some(v_flex().gap_1().children(label).child(body).into_any_element())
            })
            .collect();
        let error = queries.error.as_ref().map(|error| failure("查询失败", error, theme));
        if replies.is_empty() && error.is_none() {
            return None;
        }
        Some(
            v_flex()
                .id("dns-query-again-result")
                .role(Role::Group)
                .aria_label("重新查询的结果")
                .p_3()
                .gap_3()
                .rounded(px(super::widgets::TILE_RADIUS))
                .border_1()
                .border_color(theme.primary.opacity(0.35))
                .child(
                    h_flex()
                        .gap_2()
                        .text_size(px(13.))
                        .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("重新查询"))
                        .child(div().text_xs().font_features(tabular()).text_color(quiet_ink(theme)).child(format::day_clock(format::now_ms(), queries.asked_at))),
                )
                .children(replies)
                .children(error),
        )
    }
}

impl Render for RecordView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let entry = &self.entry;
        let queries = self.queries.as_ref().map(|q| q.get().clone());
        let running = queries.as_ref().is_some_and(|q| q.running);
        let runtime = &self.model.read(cx).runtime;
        let offered = self.session.is_some() && runtime.session == self.session && runtime.supports(dns::QUERY);
        let header = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .items_start()
                    .gap_1()
                    .child(div().flex_1().min_w_0().text_size(px(15.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(entry.domain.clone()))
                    .child(copy_button("dns-copy-domain", entry.domain.clone(), cx).tooltip("复制域名").accessibility_label("复制域名")),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_features(tabular())
                            .text_color(quiet_ink(theme))
                            .child(format!("{} · {}", types(entry), format::day_clock(format::now_ms(), entry.time))),
                    )
                    .child(action_button("dns-query-again", cx).label("重新查询").loading(running).disabled_raised(!offered).on_click(cx.listener(|this, _, _, cx| this.query_again(cx)))),
            );
        v_flex()
            .gap_4()
            .child(header)
            .children(queries.and_then(|queries| self.result(&queries, theme, cx)))
            .child(answers("record", entry, theme, cx))
            .child(figures(entry, theme))
            .child(origin(entry, window, cx))
            .children(rules(entry, theme))
            .children(upstreams(entry, theme))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn answer(kind: &str, value: &str) -> Answer {
        Answer { kind: Some(kind.into()), value: value.into() }
    }

    fn exchange(rcode: &str, answers: Vec<Answer>, error: &str) -> Upstream {
        Upstream {
            server: "a".into(),
            kind: "udp".into(),
            address: "udp://127.0.0.1".into(),
            detour: String::new(),
            query_type: "A".into(),
            duration: Duration::from_millis(12),
            rcode: rcode.into(),
            answers,
            error: error.into(),
            rejected: false,
        }
    }

    #[test]
    fn a_failing_rcode_is_the_result_whatever_records_came_with_it() {
        let entry = |rcode: &str, answers| Entry { query_type: "A".into(), rcode: rcode.into(), answers, ..Default::default() };
        let alias = answer("CNAME", "missing.test.");
        for rcode in ["NXDOMAIN", "SERVFAIL"] {
            assert_eq!(summary(&entry(rcode, vec![alias.clone()])), rcode);
        }
        assert_eq!(summary(&entry("NOERROR", vec![alias.clone(), answer("A", "192.0.2.1")])), "192.0.2.1 +1");
        assert_eq!(summary(&entry("NOERROR", vec![alias])), "missing.test.");
        assert_eq!(summary(&entry("NOERROR", Vec::new())), NO_RECORDS);
    }

    #[test]
    fn each_exchange_names_its_rcode_even_when_its_records_are_not_repeated() {
        let answered = exchange("NOERROR", vec![answer("A", "192.0.2.1")], "");
        assert_eq!((received(&answered), reply(&answered, false), reply(&answered, true)), ("NOERROR · 12 ms".into(), "192.0.2.1".into(), String::new()));
        let dangling = exchange("NXDOMAIN", vec![answer("CNAME", "missing.test.")], "");
        assert_eq!((received(&dangling), reply(&dangling, false)), ("NXDOMAIN · 12 ms".into(), "missing.test.".into()));
        let missing = exchange("NXDOMAIN", Vec::new(), "");
        assert_eq!((received(&missing), reply(&missing, false)), ("NXDOMAIN · 12 ms".into(), String::new()));
        assert_eq!(reply(&exchange("NOERROR", Vec::new(), ""), false), NO_RECORDS);
        let silent = exchange("", Vec::new(), "context deadline exceeded");
        assert_eq!((received(&silent), reply(&silent, false)), ("12 ms".into(), String::new()));
    }
}
