use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use app_state::columns::{Columns, Table};
use app_state::core::SessionId;
use app_state::core::dns::{Entry, Filter, Method, Older, Outcome, Period, QueryLog, Reading, Status, Storage};
use app_state::format;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::date_picker::{DatePicker, DatePickerEvent, DatePickerState};
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::time_field::TimePrecision;
use gpui_kit::component::{ActiveTheme, Icon, Selectable, Sizable, Theme, WindowExt, h_flex, v_flex};
use gpui_kit::TestSupportExt as _;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, Role, ScrollHandle, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, div, point, px, uniform_list,
};
use jiff::Timestamp;
use jiff::civil::{DateTime, Weekday};
use jiff::tz::TimeZone;

use super::columns::{self, Layout, ResizesColumns};
use super::dns_record::{self, RecordView};
use super::picker::{Picker, PickerItem};
use super::widgets::{self, Pressable as _, RaisedButton as _};
use super::{FocusSearch, MainView, drawer, network};
use crate::assets::AppIcon;
use crate::model::Model;

pub(super) const RECORD_TYPES: [&str; 12] = ["A", "AAAA", "HTTPS", "CNAME", "TXT", "MX", "NS", "SRV", "PTR", "SOA", "SVCB", "CAA"];

const MINUTE_MS: i64 = 60_000;
const RANGES: [(Range, &str); 5] = [
    (Range::Live, "实时"),
    (Range::Last(15), "最近 15 分钟"),
    (Range::Last(60), "最近 1 小时"),
    (Range::Last(6 * 60), "最近 6 小时"),
    (Range::Last(24 * 60), "最近 24 小时"),
];
const CUSTOM: &str = "自定义…";
const ANY: &str = "全部";

const ROW_HEIGHT: f32 = 32.;
const NARROW_ROW_HEIGHT: f32 = 48.;
const ROW_PADDING: f32 = 14.;
const ROW_GAP: f32 = 12.;
const PAGE_AHEAD: f32 = 480.;
const SPLIT_MIN_WIDTH: f32 = 820.;
const SPLIT_LIST_WIDTH: f32 = 372.;
const SPLIT_GAP: f32 = 14.;
const SERVER_MIN_WIDTH: f32 = 820.;
const SEARCH_DELAY: Duration = Duration::from_millis(250);
const SLOW: Duration = Duration::from_millis(300);
const DATE_FORMAT: &str = "%Y-%m-%d %H:%M";

const DETAILS: &str = "查询详情";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Range {
    Live,
    Last(i64),
    Between(i64, i64),
}

impl Range {
    fn period(self, now: i64) -> Period {
        match self {
            Self::Live => Period::Live,
            Self::Last(minutes) => Period::Past { since: now - minutes * MINUTE_MS, until: now },
            Self::Between(since, until) => Period::Past { since, until },
        }
    }

    fn label(self, now: i64) -> SharedString {
        match self {
            Self::Between(since, until) => format::period(now, since, until).into(),
            range => RANGES.iter().find(|(r, _)| *r == range).map_or(CUSTOM, |(_, label)| *label).into(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Server,
    Inbound,
}

impl Tag {
    fn label(self) -> &'static str {
        match self {
            Self::Server => "服务器",
            Self::Inbound => "入站",
        }
    }
}

#[derive(Clone)]
pub(super) struct Conditions {
    range: Range,
    filter: Filter,
    advanced: bool,
    search: Entity<InputState>,
}

struct Shown {
    record: Entity<RecordView>,
    id: u64,
    in_drawer: bool,
}

pub struct DnsView {
    model: Entity<Model>,
    main: WeakEntity<MainView>,
    session: Option<SessionId>,
    shown: bool,
    conditions: Conditions,
    server_input: Entity<InputState>,
    inbound_input: Entity<InputState>,
    servers: BTreeSet<String>,
    inbounds: BTreeSet<String>,
    reading: Option<(Reading, Task<()>)>,
    log: QueryLog,
    refreshed: bool,
    paused: bool,
    held_from: Option<u64>,
    slow: bool,
    details: Option<Shown>,
    split: bool,
    layout: Layout,
    dragged_columns: Option<Columns>,
    scroll: UniformListScrollHandle,
    details_scroll: ScrollHandle,
    focus: FocusHandle,
    _slow: Option<Task<()>>,
    _typing: Option<Task<()>>,
    _inputs: [Subscription; 3],
}

impl DnsView {
    pub fn new(model: Entity<Model>, main: WeakEntity<MainView>, session: Option<SessionId>, shown: bool, conditions: Option<Conditions>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        let conditions = conditions.unwrap_or_else(|| Conditions {
            range: Range::Live,
            filter: Filter::default(),
            advanced: false,
            search: cx.new(|cx| InputState::new(window, cx).placeholder("搜索域名、进程、来源、应答").clean_on_escape()),
        });
        let mut input = |value: &String| {
            let value = value.clone();
            cx.new(|cx| InputState::new(window, cx).placeholder(ANY).default_value(value))
        };
        let (server_input, inbound_input) = (input(&conditions.filter.server), input(&conditions.filter.inbound));
        let inputs = [
            cx.subscribe(&conditions.search, |this, search, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.conditions.filter.search = search.read(cx).value().trim().to_owned();
                    this._typing = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(SEARCH_DELAY).await;
                        this.update(cx, |this, cx| this.restart(cx)).ok();
                    }));
                }
            }),
            cx.subscribe(&server_input, |this, _, event: &InputEvent, cx| this.on_tag(Tag::Server, event, cx)),
            cx.subscribe(&inbound_input, |this, _, event: &InputEvent, cx| this.on_tag(Tag::Inbound, event, cx)),
        ];
        let layout = layout(&Columns::default(), super::content_width(window, cx).into());
        let mut this = Self {
            model,
            main,
            session,
            shown,
            conditions,
            server_input,
            inbound_input,
            servers: BTreeSet::new(),
            inbounds: BTreeSet::new(),
            reading: None,
            log: QueryLog::default(),
            refreshed: false,
            paused: false,
            held_from: None,
            slow: false,
            details: None,
            split: false,
            layout,
            dragged_columns: None,
            scroll: UniformListScrollHandle::new(),
            details_scroll: ScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            _slow: None,
            _typing: None,
            _inputs: inputs,
        };
        if shown {
            this.read(cx);
        }
        this
    }

    pub fn session(&self) -> Option<SessionId> {
        self.session
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub(super) fn conditions(&self) -> Conditions {
        self.conditions.clone()
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        let following = self.conditions.range == Range::Live && self.held_from.is_none();
        if shown && self.reading.is_none() {
            self.read(cx);
        } else if !shown && following {
            self.reading = None;
        }
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.held_from = None;
        self.refreshed = false;
        self.slow = false;
        self.log.error = None;
        self._slow = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            this.update(cx, |this, cx| {
                this.slow = true;
                cx.notify();
            })
            .ok();
        }));
        self.reading = self.session.map(|session| {
            let reading = self.model.read(cx).dns_query_log(Some(session), self.conditions.filter.clone(), self.conditions.range.period(format::now_ms()));
            let watch = super::on_change(reading.subscribe(), cx, |this: &mut Self, _| {
                let Some((reading, _)) = &this.reading else { return };
                let log = reading.get().clone();
                this.apply(log);
            });
            (reading, watch)
        });
        cx.notify();
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        self._typing = None;
        self.forget();
        self.details = None;
        if self.shown {
            self.read(cx);
        } else {
            self.reading = None;
        }
    }

    fn forget(&mut self) {
        self.log = QueryLog { storage: self.log.storage, ..Default::default() };
        self.scroll_to_top();
    }

    fn apply(&mut self, mut log: QueryLog) {
        if !log.loaded {
            (self.log.storage, self.log.error) = (log.storage, log.error);
            return;
        }
        for entry in &log.entries {
            for upstream in &entry.upstreams {
                remember(&mut self.servers, &upstream.server);
            }
            remember(&mut self.inbounds, &entry.inbound);
        }
        if let Some(newest) = self.held_from {
            log.entries.retain(|e| e.id <= newest);
        }
        self.log = log;
        self.refreshed = true;
    }

    fn offset(&self) -> f32 {
        -f32::from(self.scroll.0.borrow().base_handle.offset().y)
    }

    fn scroll_to_top(&self) {
        self.scroll.0.borrow().base_handle.set_offset(point(px(0.), px(0.)));
    }

    fn row_height(&self) -> f32 {
        if self.split { NARROW_ROW_HEIGHT } else { ROW_HEIGHT }
    }

    fn away(&self) -> bool {
        self.offset() > 1.
    }

    fn follow_scroll(&mut self, cx: &mut Context<Self>) {
        let Some((reading, _)) = self.reading.as_ref().filter(|_| self.refreshed) else { return };
        if self.conditions.range == Range::Live {
            match (self.paused || self.away(), self.held_from) {
                (true, None) => {
                    reading.hold();
                    self.held_from = Some(self.log.entries.first().map_or(0, |e| e.id));
                }
                (false, Some(_)) => {
                    self.read(cx);
                    return;
                }
                _ => {}
            }
        }
        let viewport = f32::from(self.scroll.0.borrow().base_handle.bounds().size.height);
        let below = self.log.entries.len() as f32 * self.row_height() - self.offset() - viewport;
        if self.log.older == Older::More && below < PAGE_AHEAD {
            self.load_older();
        }
    }

    fn load_older(&mut self) {
        if let Some((reading, _)) = &self.reading {
            reading.load_older();
            self.log.older = Older::Loading;
        }
    }

    fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        if !paused {
            self.scroll_to_top();
        }
        cx.notify();
    }

    fn change(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Self)) {
        change(self);
        self.restart(cx);
    }

    fn on_tag(&mut self, tag: Tag, event: &InputEvent, cx: &mut Context<Self>) {
        if let InputEvent::Blur | InputEvent::PressEnter { .. } = event {
            self.commit_tag(tag, cx);
        }
    }

    fn commit_tag(&mut self, tag: Tag, cx: &mut Context<Self>) {
        let value = self.tag_input(tag).read(cx).value().trim().to_owned();
        let saved = match tag {
            Tag::Server => &mut self.conditions.filter.server,
            Tag::Inbound => &mut self.conditions.filter.inbound,
        };
        if *saved != value {
            *saved = value;
            self.restart(cx);
        }
    }

    fn tag_input(&self, tag: Tag) -> &Entity<InputState> {
        match tag {
            Tag::Server => &self.server_input,
            Tag::Inbound => &self.inbound_input,
        }
    }

    fn set_tag(&mut self, tag: Tag, value: impl Into<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        let value = value.into();
        self.tag_input(tag).clone().update(cx, |input, cx| input.set_value(value, window, cx));
        self.commit_tag(tag, cx);
    }

    fn filtered(&self) -> bool {
        self.conditions.filter != Filter::default()
    }

    fn reset_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conditions.filter = Filter::default();
        for input in [&self.conditions.search, &self.server_input, &self.inbound_input] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.restart(cx);
    }

    pub fn close_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.details.take().is_some_and(|shown| shown.in_drawer) {
            drawer::close(window, cx);
        }
        cx.notify();
    }

    pub(super) fn show(&mut self, entry: &Arc<Entry>, cx: &mut Context<Self>) {
        let record = cx.new(|cx| RecordView::new(self.model.clone(), self.session, entry.clone(), cx));
        self.details = Some(Shown { record, id: entry.id, in_drawer: false });
        self.details_scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn lay_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let width = f32::from(super::content_width(window, cx));
        self.layout = layout(self.dragged_columns.as_ref().unwrap_or(&self.model.read(cx).settings.columns), width);
        let wide = width >= SPLIT_MIN_WIDTH;
        if let Some(shown) = self.details.as_mut().filter(|shown| !wide && !shown.in_drawer) {
            shown.in_drawer = true;
            let (record, view) = (shown.record.clone(), cx.weak_entity());
            window.defer(cx, move |window, cx| {
                let drawer = cx.new(|cx| RecordDrawer::new(record, view, cx));
                drawer::open(DETAILS, drawer, window, cx);
            });
        }
        let split = self.details.as_ref().is_some_and(|shown| !shown.in_drawer);
        if self.split != split {
            let offset = self.offset() / self.row_height();
            self.split = split;
            let state = self.scroll.0.borrow().base_handle.clone();
            state.set_offset(point(px(0.), px(-offset * self.row_height())));
            let selected = self.details.as_ref().and_then(|shown| self.position(shown.id));
            if let Some(index) = selected {
                self.scroll.scroll_to_item(index, ScrollStrategy::Center);
            }
        }
    }

    fn position(&self, id: u64) -> Option<usize> {
        self.log.entries.binary_search_by(|e| id.cmp(&e.id)).ok()
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.details.as_ref().and_then(|shown| self.position(shown.id));
        let next = match (event.keystroke.key.as_str(), current) {
            ("escape", _) if self.details.is_some() => {
                self.close_details(window, cx);
                cx.stop_propagation();
                return;
            }
            ("down", Some(ix)) => (ix + 1).min(self.log.entries.len().saturating_sub(1)),
            ("up", Some(ix)) => ix.saturating_sub(1),
            ("down" | "up", None) if !self.log.entries.is_empty() => 0,
            _ => return,
        };
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        let entry = self.log.entries[next].clone();
        self.show(&entry, cx);
        cx.stop_propagation();
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cleared = self.model.update(cx, |m, cx| m.clear_dns_query_log(self.session, cx));
        cx.spawn_in(window, async move |this, cx| {
            let cleared = cleared.await;
            this.update_in(cx, |this, window, cx| {
                if cleared {
                    this.forget();
                    this.servers.clear();
                    this.inbounds.clear();
                    this.paused = false;
                    this.close_details(window, cx);
                }
                if this.shown {
                    this.read(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn choose_period(&self, window: &mut Window, cx: &mut Context<Self>) {
        let now = format::now_ms();
        let (since, until) = match self.conditions.range.period(now) {
            Period::Past { since, until } => (since, until),
            Period::Live => (now - 60 * MINUTE_MS, now),
        };
        let view = cx.weak_entity();
        let form = cx.new(|cx| PeriodForm::new(since, until, view, window, cx));
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .title("自定义时间范围")
                .w(px(460.))
                .margin_top(widgets::centered_top(window, 150.))
                .entrance(DialogEntrance::FadeSlide)
                .child(form.clone())
        });
    }

    fn choice(
        &self,
        (id, name, icon): (&'static str, &'static str, AppIcon),
        current: Option<SharedString>,
        options: impl Iterator<Item = SharedString>,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Self, Option<SharedString>) + 'static,
    ) -> Picker {
        let label = current.clone().unwrap_or_else(|| name.into());
        let view = cx.weak_entity();
        let items = options.enumerate().map(|(i, option)| if i == 0 { PickerItem::new(option).apart() } else { PickerItem::new(option) });
        Picker::new(
            id,
            move |open, cx| widgets::menu_trigger(SharedString::from(format!("{id}-trigger")), name, icon, label, open, cx).into_any_element(),
            move |value, _, cx| {
                let value = (value.as_ref() != ANY).then(|| value.clone());
                view.update(cx, |this, cx| this.change(cx, |this| pick(this, value))).ok();
            },
        )
        .width(px(176.))
        .selected(Some(current.unwrap_or_else(|| ANY.into())))
        .items(std::iter::once(PickerItem::new(ANY)).chain(items))
    }

    fn range_picker(&self, cx: &mut Context<Self>) -> Picker {
        let label = self.conditions.range.label(format::now_ms());
        let custom = matches!(self.conditions.range, Range::Between(..));
        let view = cx.weak_entity();
        let selected = if custom { CUSTOM.into() } else { label.clone() };
        Picker::new(
            "dns-range",
            move |open, cx| widgets::menu_trigger("dns-range-trigger", "时间范围", AppIcon::Clock, label, open, cx).into_any_element(),
            move |name, window, cx| {
                let range = RANGES.iter().find(|(_, label)| *label == name.as_ref()).map(|(range, _)| *range);
                view.update(cx, |this, cx| match range {
                    Some(range) => this.change(cx, |this| this.conditions.range = range),
                    None => this.choose_period(window, cx),
                })
                .ok();
            },
        )
        .width(px(176.))
        .selected(Some(selected))
        .items(RANGES.iter().map(|(_, label)| PickerItem::new(*label)).chain([PickerItem::new(CUSTOM).apart()]))
    }

    fn type_picker(&self, cx: &mut Context<Self>) -> Picker {
        let options = RECORD_TYPES.map(SharedString::from).into_iter();
        self.choice(("dns-type", "类型", AppIcon::Filter), self.conditions.filter.query_type.clone().map(Into::into), options, cx, |this, value| {
            this.conditions.filter.query_type = value.map(Into::into);
        })
    }

    fn status_picker(&self, cx: &mut Context<Self>) -> Picker {
        let options = Status::ALL.into_iter().map(|s| s.text().into());
        self.choice(("dns-status", "状态", AppIcon::ListChecks), self.conditions.filter.status.map(|s| s.text().into()), options, cx, |this, value| {
            this.conditions.filter.status = value.and_then(|value| Status::ALL.into_iter().find(|s| s.text() == value.as_ref()));
        })
    }

    fn method_picker(&self, cx: &mut Context<Self>) -> Picker {
        let options = Method::ALL.into_iter().map(|m| m.text().into());
        self.choice(("dns-method", "查询方式", AppIcon::Route), self.conditions.filter.method.map(|m| m.text().into()), options, cx, |this, value| {
            this.conditions.filter.method = value.and_then(|value| Method::ALL.into_iter().find(|m| m.text() == value.as_ref()));
        })
    }

    fn tag_field(&self, tag: Tag, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (id, seen, current) = match tag {
            Tag::Server => ("dns-server", &self.servers, &self.conditions.filter.server),
            Tag::Inbound => ("dns-inbound", &self.inbounds, &self.conditions.filter.inbound),
        };
        let mut options = seen.clone();
        remember(&mut options, current);
        let view = cx.weak_entity();
        let options = options.into_iter().enumerate().map(|(i, option)| if i == 0 { PickerItem::new(option).apart() } else { PickerItem::new(option) });
        let candidates = Picker::new(
            id,
            move |open, cx| super::probes::preset_trigger(SharedString::from(format!("{id}-trigger")), format!("选择{}", tag.label()), open, cx),
            move |value, window, cx| {
                view.update(cx, |this, cx| this.set_tag(tag, value.clone(), window, cx)).ok();
            },
        )
        .anchor(Anchor::TopRight)
        .width(px(220.))
        .selected(Some(current.clone()))
        .items(std::iter::once(PickerItem::new("").label(ANY)).chain(options));
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(div().flex_shrink_0().text_xs().text_color(cx.theme().muted_foreground).child(tag.label()))
            .child(div().flex_1().min_w_0().child(widgets::text_input(self.tag_input(tag), cx).text_xs().pr_1().suffix(candidates).aria_label(tag.label())))
    }

    fn chip(&self, id: &'static str, text: String, theme: &Theme, cx: &mut Context<Self>, remove: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static) -> AnyElement {
        h_flex()
            .id(id)
            .test_support()
            .role(Role::Button)
            .aria_label(SharedString::from(format!("取消筛选 {text}")))
            .min_w_0()
            .h(px(26.))
            .pl_2p5()
            .pr_1p5()
            .gap_1p5()
            .rounded(px(widgets::CONTROL_RADIUS))
            .bg(widgets::word_fill(theme.primary))
            .text_color(widgets::tint_ink(theme.primary, theme))
            .text_size(px(12.))
            .pressable(theme)
            .cursor_pointer()
            .hover(|s| s.bg(widgets::word_fill_hover(theme.primary)))
            .on_click(cx.listener(move |this, _, window, cx| remove(this, window, cx)))
            .child(div().min_w_0().truncate().child(text))
            .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(Icon::new(AppIcon::Close).size(px(12.))))
            .into_any_element()
    }

    fn advanced_row(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.conditions.advanced {
            let method = self.method_picker(cx);
            return Some(h_flex().gap_4().child(self.tag_field(Tag::Server, cx)).child(self.tag_field(Tag::Inbound, cx)).child(method));
        }
        let mut chips = Vec::new();
        for (id, tag, value) in [("dns-chip-server", Tag::Server, &self.conditions.filter.server), ("dns-chip-inbound", Tag::Inbound, &self.conditions.filter.inbound)] {
            if !value.is_empty() {
                let text = format!("{} {value}", tag.label());
                chips.push(self.chip(id, text, theme, cx, move |this, window, cx| this.set_tag(tag, "", window, cx)));
            }
        }
        if let Some(method) = self.conditions.filter.method {
            chips.push(self.chip("dns-chip-method", method.text().into(), theme, cx, |this, _, cx| this.change(cx, |this| this.conditions.filter.method = None)));
        }
        (!chips.is_empty()).then(|| h_flex().gap_2().children(chips))
    }

    fn toolbar(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let advanced = widgets::action_button("dns-advanced", cx)
            .px_0()
            .w(px(widgets::CONTROL_HEIGHT))
            .icon(Icon::new(AppIcon::Sliders))
            .accessibility_label("高级筛选")
            .tooltip("高级筛选")
            .selected(self.conditions.advanced)
            .toggled(self.conditions.advanced)
            .on_click(cx.listener(|this, _, _, cx| {
                this.conditions.advanced = !this.conditions.advanced;
                cx.notify();
            }));
        let reset = self.filtered().then(|| {
            widgets::quiet_button("dns-reset", cx)
                .icon(Icon::new(AppIcon::XCircle))
                .accessibility_label("重置筛选")
                .tooltip("重置筛选")
                .on_click(cx.listener(|this, _, window, cx| this.reset_filters(window, cx)))
        });
        let pause = (self.conditions.range == Range::Live).then(|| {
            if self.paused {
                widgets::primary_button("dns-pause").icon(AppIcon::Play).label("继续").tooltip("继续追踪")
            } else {
                widgets::action_button("dns-pause", cx).icon(AppIcon::Pause).label("暂停").tooltip("暂停追踪")
            }
            .disabled_raised(!self.log.loaded)
            .on_click(cx.listener(|this, _, _, cx| this.set_paused(!this.paused, cx)))
        });
        let row = h_flex()
            .gap_2()
            .child(self.range_picker(cx))
            .child(self.type_picker(cx))
            .child(self.status_picker(cx))
            .child(advanced)
            .child(div().flex_1().min_w_0().child(widgets::toolbar_search(&self.conditions.search, cx).aria_label("搜索")))
            .children(reset)
            .children(pause);
        v_flex().gap_2().child(row).children(self.advanced_row(theme, cx))
    }

    fn row(&self, ix: usize, entry: &Arc<Entry>, now: i64, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.details.as_ref().is_some_and(|shown| shown.id == entry.id);
        let clicked = entry.clone();
        let base = div()
            .id(SharedString::from(format!("dns-row-{}", entry.id)))
            .test_support()
            .role(Role::ListItem)
            .aria_label(SharedString::from(entry.domain.clone()))
            .aria_selected(selected)
            .relative()
            .w_full()
            .h(px(self.row_height()))
            .px(px(ROW_PADDING))
            .flex()
            .cursor_pointer()
            .when(ix % 2 == 1, |el| el.bg(widgets::row_stripe(theme)))
            .when(selected, |el| el.bg(widgets::row_selection(theme)).child(widgets::edge_bar(widgets::accent_ink(theme))))
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                if this.details.as_ref().is_some_and(|shown| shown.id == clicked.id) {
                    this.close_details(window, cx);
                } else {
                    this.show(&clicked, cx);
                }
            }));
        if self.split { self.narrow_row(base.flex_col().justify_center().gap_0p5(), entry, now, theme) } else { self.wide_row(base.items_center().gap(px(ROW_GAP)), entry, now, theme) }.into_any_element()
    }

    fn cell(&self, column: Column) -> Div {
        let cell = self.layout.cell(column as usize);
        match column {
            Column::Duration | Column::Time => cell.text_right().font_features(widgets::tabular()),
            _ => cell,
        }
    }

    fn wide_row(&self, row: widgets::ObservedDiv, entry: &Entry, now: i64, theme: &Theme) -> widgets::ObservedDiv {
        let muted = theme.muted_foreground;
        let process = (self.layout.shows(Column::Server as usize) && !entry.process.is_empty()).then(|| div().flex_1().min_w_0().truncate().text_xs().text_color(muted).child(entry.process_name().to_owned()));
        row.text_sm()
            .child(
                self.cell(Column::Domain)
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(div().flex_shrink_0().max_w_full().truncate().font_weight(FontWeight::MEDIUM).child(entry.domain.clone()))
                    .children(process),
            )
            .child(self.cell(Column::Type).text_xs().text_color(muted).child(dns_record::types(entry)))
            .child(self.cell(Column::Result).text_xs().text_color(result_ink(entry, theme)).child(dns_record::summary(entry)))
            .when(self.layout.shows(Column::Server as usize), |el| el.child(self.cell(Column::Server).text_xs().text_color(muted).child(dns_record::server(entry))))
            .child(self.cell(Column::Duration).text_xs().child(format::short_duration(entry.duration)))
            .child(self.cell(Column::Time).text_xs().text_color(muted).child(format::day_clock(now, entry.time)))
    }

    fn narrow_row(&self, row: widgets::ObservedDiv, entry: &Entry, now: i64, theme: &Theme) -> widgets::ObservedDiv {
        let muted = theme.muted_foreground;
        row.child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(entry.domain.clone()))
                .child(div().flex_shrink_0().text_xs().font_features(widgets::tabular()).text_color(muted).child(format::day_clock(now, entry.time))),
        )
        .child(
            h_flex()
                .gap_2()
                .text_xs()
                .child(div().flex_shrink_0().text_color(muted).child(dns_record::types(entry)))
                .child(div().flex_1().min_w_0().truncate().text_color(result_ink(entry, theme)).child(dns_record::summary(entry)))
                .child(div().flex_shrink_0().font_features(widgets::tabular()).text_color(muted).child(format::short_duration(entry.duration))),
        )
    }

    fn tail(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let row = h_flex().w_full().h(px(self.row_height())).justify_center().gap_2().text_xs().text_color(theme.muted_foreground);
        match &self.log.older {
            Older::More | Older::Loading => row.child("加载中…"),
            Older::End => row.child(if self.conditions.range == Range::Live { "没有更早的记录" } else { "所选时间内没有更早的记录" }),
            Older::Failed(error) => row
                .child(div().min_w_0().truncate().text_color(theme.danger).child(format!("读取失败：{}", error.text())))
                .child(widgets::quiet_button("dns-older-retry", cx).xsmall().label("重试").on_click(cx.listener(|this, _, _, cx| {
                    this.load_older();
                    cx.notify();
                }))),
        }
        .into_any_element()
    }

    fn list(&self, now: i64, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let list = uniform_list(
            "dns-records",
            self.log.entries.len() + 1,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let theme = cx.theme().clone();
                range
                    .map(|ix| match this.log.entries.get(ix) {
                        Some(entry) => this.row(ix, entry, now, &theme, cx),
                        None => this.tail(&theme, cx),
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        div().id("dns-list").role(Role::List).aria_label("DNS 查询记录").size_full().child(list)
    }

    fn latest_button(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        widgets::floating_button("dns-latest", "返回最新", AppIcon::ArrowUp, self.conditions.range == Range::Live && self.away(), theme, cx.listener(|this, _, _, cx| this.set_paused(false, cx))).into_any_element()
    }

    fn empty(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.session.is_none() {
            return plain(self.model.read(cx).awaiting_core(), cx).into_any_element();
        }
        if self.log.storage == Some(Storage::Disabled) {
            let (settings, tool) = (self.main.clone(), self.main.clone());
            return plain("DNS 查询日志未启用", cx)
                .child(
                    h_flex()
                        .gap_2()
                        .child(widgets::action_button("dns-open-settings", cx).label("前往设置").on_click(move |_, window, cx| {
                            settings.update(cx, |main, cx| main.show_network(network::Section::Experimental, window, cx)).ok();
                        }))
                        .child(widgets::action_button("dns-open-lookup", cx).label("打开 DNS 查询工具").on_click(move |_, window, cx| {
                            tool.update(cx, |main, cx| main.open_dns_lookup(window, cx)).ok();
                        })),
                )
                .into_any_element();
        }
        if let Some(error) = &self.log.error {
            let retry = widgets::action_button("dns-retry", cx).label("重试").on_click(cx.listener(|this, _, _, cx| this.read(cx)));
            return plain("", cx).child(div().max_w(px(420.)).child(widgets::failure("读取失败", error, cx.theme()))).child(retry).into_any_element();
        }
        if !self.log.loaded {
            return plain(if self.slow { "加载中…" } else { "" }, cx).into_any_element();
        }
        if self.filtered() {
            return widgets::empty_list("没有符合条件的记录", Some(cx.listener(|this, _, window, cx| this.reset_filters(window, cx))), cx).into_any_element();
        }
        plain(if self.conditions.range == Range::Live { "暂无记录" } else { "所选时间内没有记录" }, cx).into_any_element()
    }

    fn details_panel(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let shown = self.details.as_ref().filter(|shown| !shown.in_drawer)?;
        Some(
            widgets::card(theme)
                .id("dns-details")
                .role(Role::Group)
                .aria_label(DETAILS)
                .p_0()
                .gap_0()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .child(
                    h_flex()
                        .h(px(40.))
                        .flex_shrink_0()
                        .pl_4()
                        .pr_2()
                        .border_b_1()
                        .border_color(widgets::hairline(theme))
                        .child(div().flex_1().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(DETAILS))
                        .child(
                            widgets::quiet_button("dns-details-close", cx)
                                .icon(Icon::new(AppIcon::Close))
                                .accessibility_label("关闭详情")
                                .tooltip("关闭")
                                .on_click(cx.listener(|this, _, window, cx| this.close_details(window, cx))),
                        ),
                )
                .child(div().id("dns-details-content").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.details_scroll).p_4().child(shown.record.clone())),
        )
    }

    pub(super) fn header(&self, cx: &App) -> impl IntoElement + use<> {
        let m = self.model.read(cx);
        let running = self.session.is_some() && m.runtime.session == self.session;
        let clearable = running && matches!(self.log.storage, Some(Storage::Memory | Storage::Persistent));
        let persistent = self.log.storage == Some(Storage::Persistent);
        let main = self.main.clone();
        let settings = widgets::quiet_button("dns-settings", cx)
            .label("日志设置")
            .on_click(move |_, window, cx| {
                main.update(cx, |main, cx| main.show_network(network::Section::Experimental, window, cx)).ok();
            });
        let (model, session, main) = (self.model.clone(), self.session, self.main.clone());
        let more = widgets::quiet_button("dns-more", cx)
            .icon(Icon::new(AppIcon::DotsThree))
            .accessibility_label("更多")
            .tooltip("更多")
            .menu(Anchor::TopRight, move |menu, _, _| {
                let (model, main) = (model.clone(), main.clone());
                menu.min_w(px(180.))
                    .item(PopupMenuItem::new("清除 DNS 缓存").icon(Icon::new(AppIcon::Refresh)).disabled(!running).on_click(move |_, _, cx| {
                        model.update(cx, |m, cx| m.clear_dns_cache(session, cx));
                    }))
                    .item(PopupMenuItem::new("清空查询记录…").icon(Icon::new(AppIcon::Delete)).disabled(!clearable).on_click(move |_, window, cx| {
                        main.update(cx, |main, cx| confirm_clear(main.dns.downgrade(), persistent, window, cx)).ok();
                    }))
            });
        h_flex().flex_1().children(count(self.log.entries.len(), cx.theme())).child(div().flex_1()).child(h_flex().gap_0p5().child(settings).child(more))
    }
}

fn count(records: usize, theme: &Theme) -> Option<Div> {
    (records > 0).then(|| div().pt(px(5.)).text_size(px(13.)).font_features(widgets::tabular()).text_color(theme.muted_foreground).child(format::grouped(records)))
}

fn confirm_clear(view: WeakEntity<DnsView>, persistent: bool, window: &mut Window, cx: &mut App) {
    let description = if persistent {
        "删除全部 DNS 查询记录，包含磁盘中的历史记录，不受当前筛选影响，不能撤销"
    } else {
        "删除内存中的全部 DNS 查询记录，不受当前筛选影响，不能撤销"
    };
    window.open_alert_dialog(cx, move |alert, window, _| {
        let view = view.clone();
        alert
            .confirm()
            .margin_top(widgets::centered_top(window, widgets::ALERT_HEIGHT))
            .entrance(DialogEntrance::FadeSlide)
            .title("清空查询记录？")
            .description(description)
            .ok_text("清空")
            .ok_variant(ButtonVariant::Danger)
            .cancel_text("取消")
            .on_ok(move |_, window, cx| {
                view.update(cx, |view, cx| view.clear(window, cx)).ok();
                true
            })
    });
}

fn remember(tags: &mut BTreeSet<String>, tag: &str) {
    if !tag.is_empty() && !tags.contains(tag) {
        tags.insert(tag.to_owned());
    }
}

fn plain(text: &'static str, cx: &App) -> Div {
    widgets::empty_list(text, None::<fn(&gpui_kit::ClickEvent, &mut Window, &mut App)>, cx)
}

fn result_ink(entry: &Entry, theme: &Theme) -> gpui_kit::Hsla {
    match entry.outcome() {
        Outcome::Answered => theme.foreground,
        Outcome::TimedOut | Outcome::Failed => theme.danger,
        Outcome::NoRecords | Outcome::Rcode(_) | Outcome::Rejected => theme.muted_foreground,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Column {
    Domain,
    Type,
    Result,
    Server,
    Duration,
    Time,
}

const COLUMNS: [(Column, &str); 6] =
    [(Column::Domain, "域名"), (Column::Type, "类型"), (Column::Result, "结果"), (Column::Server, "服务器"), (Column::Duration, "耗时"), (Column::Time, "时间")];

fn layout(columns: &Columns, width: f32) -> Layout {
    let shown = COLUMNS.iter().map(|&(column, _)| column).filter(|&column| column != Column::Server || width >= SERVER_MIN_WIDTH);
    Layout::new(columns, Table::Dns, shown.map(|column| column as usize), ROW_PADDING, ROW_GAP, width - 2. - 2. * ROW_PADDING)
}

impl ResizesColumns for DnsView {
    fn model(&self) -> &Entity<Model> {
        &self.model
    }

    fn dragged_columns(&mut self) -> &mut Option<Columns> {
        &mut self.dragged_columns
    }
}

impl Render for DnsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.lay_out(window, cx);
        self.follow_scroll(cx);
        let now = format::now_ms();
        let theme = cx.theme().clone();
        let header = columns::head("dns-columns", 28., ROW_PADDING, ROW_GAP, &theme);
        let header = if self.split {
            header.justify_between().child("域名").child("时间")
        } else {
            self.layout.resizable(header.children(COLUMNS.iter().filter(|(column, _)| self.layout.shows(*column as usize)).map(|&(column, title)| self.cell(column).child(title))), &theme, cx)
        };
        let body = if self.log.entries.is_empty() || self.log.error.is_some() { self.empty(cx) } else { self.list(now, cx).into_any_element() };
        let latest = self.latest_button(&theme, cx);
        let list = widgets::card(&theme)
            .id("dns-card")
            .role(Role::Group)
            .aria_label("DNS 查询记录")
            .track_focus(&self.focus)
            .focus_visible(|s| s.border_color(theme.ring))
            .on_key_down(cx.listener(Self::on_key))
            .p_0()
            .gap_0()
            .h_full()
            .min_w_0()
            .overflow_hidden()
            .map(|el| if self.split { el.w(px(SPLIT_LIST_WIDTH)).flex_shrink_0() } else { el.flex_1() })
            .child(header)
            .child(
                v_flex()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .child(div().absolute().left_0().right_0().top_3().flex().justify_center().child(latest)),
            );
        let details = self.details_panel(&theme, cx);
        v_flex()
            .key_context(super::SEARCHABLE)
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                let focus = this.conditions.search.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }))
            .size_full()
            .gap_3()
            .child(self.toolbar(&theme, cx))
            .child(h_flex().flex_1().min_h_0().w_full().gap(px(SPLIT_GAP)).child(list).children(details))
    }
}

struct RecordDrawer {
    record: Entity<RecordView>,
}

impl RecordDrawer {
    fn new(record: Entity<RecordView>, view: WeakEntity<DnsView>, cx: &mut Context<Self>) -> Self {
        let shown = record.entity_id();
        cx.on_release(move |_, cx| {
            view.update(cx, |view, cx| {
                if view.details.as_ref().is_some_and(|details| details.record.entity_id() == shown) {
                    view.details = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        Self { record }
    }
}

impl Render for RecordDrawer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().id("dns-details-drawer").size_full().overflow_y_scroll().child(div().px(px(drawer::PADDING_X)).pb(px(drawer::PADDING_X)).child(self.record.clone()))
    }
}

struct PeriodForm {
    view: WeakEntity<DnsView>,
    since: Entity<DatePickerState>,
    until: Entity<DatePickerState>,
    _changes: [Subscription; 2],
}

impl PeriodForm {
    fn new(since: i64, until: i64, view: WeakEntity<DnsView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut picker = |at: i64| {
            cx.new(|cx| {
                let mut picker = DatePickerState::new(window, cx).date_format(DATE_FORMAT).time_precision(TimePrecision::Minute).first_day_of_week(Weekday::Monday);
                picker.set_date_time(local_time(at), window, cx);
                picker
            })
        };
        let (since, until) = (picker(since), picker(until));
        let changes = [&since, &until].map(|picker| cx.subscribe(picker, |_, _, _: &DatePickerEvent, cx| cx.notify()));
        Self { view, since, until, _changes: changes }
    }

    fn period(&self, cx: &App) -> Option<(i64, i64)> {
        let minute = |picker: &Entity<DatePickerState>| unix_ms(picker.read(cx).date_time().start()?);
        let (since, until) = (minute(&self.since)?, minute(&self.until)?);
        (since <= until).then_some((since, until + MINUTE_MS - 1))
    }
}

fn local_time(unix_ms: i64) -> DateTime {
    TimeZone::system().to_datetime(Timestamp::from_millisecond(unix_ms).unwrap_or_default())
}

fn unix_ms(time: DateTime) -> Option<i64> {
    TimeZone::system().to_timestamp(time).ok().map(Timestamp::as_millisecond)
}

impl Render for PeriodForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let period = self.period(cx);
        let field = |label: &'static str, picker: &Entity<DatePickerState>| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(widgets::secondary_ink(theme)).child(label))
                .child(DatePicker::new(picker).small().accessibility_label(label))
        };
        let view = self.view.clone();
        v_flex()
            .py(px(widgets::FOCUS_RING_ROOM))
            .gap_4()
            .child(h_flex().gap_3().child(field("开始", &self.since)).child(field("结束", &self.until)))
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(widgets::action_button("dns-period-cancel", cx).label("取消").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(widgets::primary_button("dns-period-apply").label("确定").disabled_raised(period.is_none()).on_click(move |_, window, cx| {
                        let Some((since, until)) = period else { return };
                        window.close_dialog(cx);
                        view.update(cx, |view, cx| view.change(cx, |view| view.conditions.range = Range::Between(since, until))).ok();
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use app_state::ErrorKind;
    use app_state::core::Snapshot;
    use app_state::core::dns::{Answer, Upstream};
    use gpui_kit::TestAppContext;
    use gpui_kit::test::TestWindowExt;

    use super::*;
    use crate::view::Page;
    use crate::view::test_ui::Ui;

    fn session(number: u64) -> Snapshot {
        Snapshot { session: Some(SessionId::new(number, number)), ..Default::default() }
    }

    fn entry(id: u64) -> Arc<Entry> {
        let upstream = Upstream { server: format!("dns-{}", id % 2), kind: "udp".into(), address: String::new(), detour: String::new(), query_type: "A".into(), duration: Duration::ZERO, rcode: String::new(), answers: Vec::new(), error: String::new(), rejected: false };
        Arc::new(Entry { id, time: id as i64, domain: format!("{id}.test"), inbound: "in".into(), upstreams: vec![upstream], ..Default::default() })
    }

    fn log(ids: std::ops::RangeInclusive<u64>, older: Older) -> QueryLog {
        QueryLog { storage: Some(Storage::Persistent), loaded: true, entries: ids.rev().map(entry).collect(), older, error: None }
    }

    struct Dns(Ui);

    impl Dns {
        async fn open(cx: &mut TestAppContext) -> Self {
            let ui = Ui::open(cx).await;
            ui.run_core(session(1), cx);
            ui.show(Page::Dns, cx);
            Self(ui)
        }

        fn view(&self, cx: &mut TestAppContext) -> Entity<DnsView> {
            self.0.view.read_with(cx, |main, _| main.dns.clone())
        }

        fn receive(&self, log: QueryLog, cx: &mut TestAppContext) {
            self.view(cx).update(cx, |view, cx| {
                view.apply(log);
                cx.notify();
            });
            self.draw(cx);
        }

        fn draw(&self, cx: &mut TestAppContext) {
            for _layout_then_scroll in 0..2 {
                self.0.act(cx, |window, cx| window.render_frame(cx));
            }
        }

        fn scroll(&self, to: f32, cx: &mut TestAppContext) {
            self.view(cx).update(cx, |view, cx| {
                view.scroll.0.borrow().base_handle.set_offset(point(px(0.), px(-to)));
                cx.notify();
            });
            self.draw(cx);
        }

        fn click(&self, id: &'static str, cx: &mut TestAppContext) {
            self.0.act(cx, |window, cx| window.click(id, cx));
            self.draw(cx);
        }

        fn ids(&self, cx: &mut TestAppContext) -> Vec<u64> {
            self.view(cx).read_with(cx, |view, _| view.log.entries.iter().map(|e| e.id).collect())
        }
    }

    #[gpui_kit::test]
    async fn new_records_wait_while_reading_away_from_the_top(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        dns.receive(log(1..=100, Older::End), cx);
        dns.receive(log(1..=101, Older::End), cx);
        assert_eq!(dns.ids(cx).first(), Some(&101));

        dns.scroll(320., cx);
        dns.receive(log(1..=110, Older::End), cx);
        assert_eq!(dns.ids(cx).first(), Some(&101));
        assert_eq!(dns.view(cx).read_with(cx, |view, _| view.offset()), 320.);

        dns.click("dns-latest", cx);
        assert_eq!(dns.view(cx).read_with(cx, |view, _| (view.offset(), view.held_from, view.refreshed)), (0., None, false));
        assert!(dns.view(cx).read_with(cx, |view, _| view.details.is_none()));
        assert_eq!(dns.ids(cx).first(), Some(&101));
        dns.receive(log(5..=120, Older::More), cx);
        assert_eq!((dns.ids(cx).first(), dns.ids(cx).last()), (Some(&120), Some(&5)));
    }

    #[gpui_kit::test]
    async fn a_paused_list_still_takes_older_records(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        dns.receive(log(101..=300, Older::More), cx);
        dns.click("dns-pause", cx);
        dns.receive(log(101..=305, Older::More), cx);
        assert_eq!((dns.ids(cx).first(), dns.ids(cx).len()), (Some(&300), 200));
        dns.scroll(200. * ROW_HEIGHT - 700., cx);
        assert_eq!(dns.view(cx).read_with(cx, |view, _| view.log.older.clone()), Older::Loading);
        dns.receive(log(1..=305, Older::End), cx);
        assert_eq!((dns.ids(cx).first(), dns.ids(cx).len()), (Some(&300), 300));

        dns.click("dns-pause", cx);
        assert!(dns.view(cx).read_with(cx, |view, _| !view.paused && view.held_from.is_none() && view.offset() == 0.));
    }

    #[gpui_kit::test]
    async fn a_new_condition_takes_the_old_records_and_details_away_at_once(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        dns.receive(log(1..=100, Older::End), cx);
        dns.click("dns-row-99", cx);
        assert!(dns.view(cx).read_with(cx, |view, _| view.details.is_some() && view.split));
        dns.view(cx).update(cx, |view, cx| view.change(cx, |view| view.conditions.filter.status = Some(Status::Cached)));
        assert!(dns.ids(cx).is_empty());
        assert!(dns.view(cx).read_with(cx, |view, _| view.details.is_none() && !view.log.loaded));

        dns.receive(log(1..=2, Older::End), cx);
        dns.view(cx).update(cx, |view, cx| view.read(cx));
        assert_eq!(dns.ids(cx), [2, 1]);
    }

    #[gpui_kit::test]
    async fn details_keep_the_records_of_a_failing_answer(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        let alias = Answer { kind: Some("CNAME".into()), value: "missing.test.".into() };
        let failing = Entry { id: 9, domain: "alias.test".into(), query_type: "A".into(), rcode: "NXDOMAIN".into(), answers: vec![alias], ..Default::default() };
        let mut received = log(1..=2, Older::End);
        received.entries.insert(0, Arc::new(failing));
        dns.receive(received, cx);
        dns.click("dns-row-9", cx);
        assert!(dns.0.act(cx, |window, _| window.try_find("copy-record-answer-0").is_some()));
        dns.click("dns-row-1", cx);
        assert!(dns.0.act(cx, |window, _| window.try_find("copy-record-answer-0").is_none()));
    }

    #[gpui_kit::test]
    async fn a_failure_is_shown_in_place_of_the_records_until_they_are_read_again(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        let shows = |id: &'static str, cx: &mut TestAppContext| dns.0.act(cx, |window, _| window.try_find(id).is_some());
        let failed = QueryLog { error: Some(ErrorKind::Superseded.into()), ..log(1..=2, Older::End) };
        dns.receive(failed, cx);
        assert_eq!((shows("dns-retry", cx), shows("dns-row-2", cx)), (true, false));
        dns.click("dns-retry", cx);
        dns.receive(log(1..=3, Older::End), cx);
        assert_eq!((shows("dns-retry", cx), shows("dns-row-3", cx)), (false, true));
    }

    #[gpui_kit::test]
    async fn another_core_session_keeps_the_conditions_only(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        dns.receive(log(1..=100, Older::End), cx);
        dns.view(cx).update(cx, |view, cx| view.change(cx, |view| (view.conditions.range, view.conditions.filter.server) = (Range::Last(60), "old".into())));
        dns.receive(log(1..=100, Older::End), cx);
        dns.click("dns-row-99", cx);
        dns.0.run_core(session(2), cx);
        dns.draw(cx);
        assert!(dns.ids(cx).is_empty());
        dns.view(cx).read_with(cx, |view, cx| {
            assert!(view.details.is_none() && view.shown && view.reading.is_some());
            assert!(view.conditions.range == Range::Last(60) && view.conditions.filter.server == "old" && view.server_input.read(cx).value() == "old");
            assert!(view.servers.is_empty());
        });
    }

    #[gpui_kit::test]
    async fn typed_words_filter_until_they_are_cleared(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        let input = dns.view(cx).read_with(cx, |view, _| view.conditions.search.clone());
        dns.0.act(cx, |window, cx| input.focus_handle(cx).focus(window, cx));
        dns.0.input("example ", cx);
        assert_eq!(dns.view(cx).read_with(cx, |view, _| view.conditions.filter.search.clone()), "example");
        dns.0.press("escape", cx);
        assert!(dns.view(cx).read_with(cx, |view, _| !view.filtered()));
    }

    #[gpui_kit::test]
    async fn server_names_come_from_records_and_from_typing(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        dns.receive(log(1..=2, Older::End), cx);
        dns.view(cx).read_with(cx, |view, _| {
            assert_eq!(view.servers.iter().collect::<Vec<_>>(), ["dns-0", "dns-1"]);
            assert_eq!(view.inbounds.iter().collect::<Vec<_>>(), ["in"]);
        });
        dns.click("dns-advanced", cx);
        let input = dns.view(cx).read_with(cx, |view, _| view.server_input.clone());
        dns.0.act(cx, |window, cx| input.focus_handle(cx).focus(window, cx));
        dns.0.input("retired", cx);
        assert!(dns.view(cx).read_with(cx, |view, _| view.conditions.filter.server.is_empty()));
        dns.0.press("enter", cx);
        assert_eq!(dns.view(cx).read_with(cx, |view, _| view.conditions.filter.server.clone()), "retired");
        dns.click("dns-advanced", cx);
        dns.click("dns-chip-server", cx);
        assert!(dns.view(cx).read_with(cx, |view, _| !view.filtered()));
    }

    #[gpui_kit::test]
    async fn a_narrow_window_shows_details_in_a_drawer(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        dns.receive(log(1..=100, Older::End), cx);
        cx.simulate_window_resize(dns.0.window, gpui_kit::size(px(1020.), px(640.)));
        dns.draw(cx);
        dns.click("dns-row-99", cx);
        assert!(dns.0.act(cx, |_, cx| drawer::is_open(cx)));
        assert!(dns.view(cx).read_with(cx, |view, _| view.details.as_ref().is_some_and(|shown| shown.in_drawer) && !view.split));
        dns.0.run_core(session(2), cx);
        assert!(!dns.0.act(cx, |_, cx| drawer::is_open(cx)));
    }

    #[gpui_kit::test]
    async fn leaving_the_page_ends_only_what_is_followed(cx: &mut TestAppContext) {
        let dns = Dns::open(cx).await;
        let reads = |cx: &mut TestAppContext| dns.view(cx).read_with(cx, |view, _| view.reading.is_some());
        dns.receive(log(1..=100, Older::End), cx);
        dns.0.show(Page::Logs, cx);
        assert!(!reads(cx));
        dns.0.show(Page::Dns, cx);
        assert!(reads(cx));
        dns.receive(log(1..=100, Older::End), cx);
        dns.scroll(640., cx);
        dns.0.show(Page::Logs, cx);
        assert!(reads(cx));
        dns.0.show(Page::Dns, cx);
        assert_eq!(dns.view(cx).read_with(cx, |view, _| (view.offset(), view.held_from)), (640., Some(100)));
    }

    #[test]
    fn a_chosen_minute_keeps_its_time() {
        for at in [0, 1_800_000_000_000, 1_772_323_200_000] {
            assert_eq!(unix_ms(local_time(at)), Some(at));
        }
    }
}
