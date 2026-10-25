//! The selected profile laid out by the bundled core's schema, on the overview while stopped
//! (design: docs/design/preview.md): a summary first, then one page per kind of content, items
//! grouped by type. References jump to what they name. A page is a flat list of rows, laid out
//! only where visible.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use app_state::format;
use app_state::outline::{Entries, Field, Item, Location, Outline, Rule, Shown};
use app_state::profiles::ProfileId;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, AppContext, Context, Div, Entity, FontWeight, Hsla, InteractiveElement, IntoElement, ListAlignment,
    ListOffset, ListState, ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, hsla,
    list, px, relative,
};

use super::widgets::{AnyIcon, Segmented, amber_color, avatar, badge, card, dot, metric, name_color, node_background, sky_color, tabular, teal_color, up_color};
use crate::assets::AppIcon;
use crate::model::Model;

const MONO: &str = "Menlo";
/// References shown in a row before "+N".
const ROW_REFS: usize = 3;
/// Values on an item's second line.
const ROW_VALUES: usize = 4;
/// The narrowest a summary tile or a fact gets before the row wraps.
const TILE_MIN: f32 = 140.;
/// Where a row's text starts in its group: past the avatar or the number. Dividers start here.
const TEXT_INSET: f32 = 12. + 28. + 12.;
/// The card's height when the window is short; otherwise it takes the space left.
const MIN_HEIGHT: f32 = 360.;

/// Pages after the summary: id, title, the top-level keys on it. The rest go to "其他".
const PAGES: &[(&str, &str, &[&str])] = &[
    ("outbound", "出站", &["outbounds", "endpoints", "providers"]),
    ("route", "路由", &["route"]),
    ("dns", "DNS", &["dns"]),
    ("inbound", "入站", &["inbounds"]),
];

fn green_color() -> Hsla {
    hsla(145. / 360., 0.63, 0.42, 1.)
}

fn grey_color() -> Hsla {
    hsla(220. / 360., 0.09, 0.55, 1.)
}

fn title(key: &str) -> SharedString {
    let name = match key {
        "log" => "日志",
        "dns" => "DNS",
        "ntp" => "NTP",
        "certificate" => "证书",
        "certificate_providers" => "证书提供者",
        "http_clients" => "HTTP 客户端",
        "network_namespaces" => "网络命名空间",
        "endpoints" => "端点",
        "inbounds" => "入站",
        "outbounds" => "出站",
        "providers" => "订阅源",
        "route" => "路由",
        "services" => "服务",
        "experimental" => "实验性",
        "servers" => "服务器",
        "rules" => "规则",
        "rule_set" => "规则集",
        other => return SharedString::from(other.to_owned()),
    };
    name.into()
}

/// A heading's icon and color: by the list inside a section, else by the section.
fn style(section: &str, list: Option<&str>) -> (Icon, Hsla) {
    match (section, list) {
        ("route", Some("rule_set")) => (Icon::new(AnyIcon::Layers), amber_color()),
        ("route", _) => (Icon::new(AnyIcon::Route), amber_color()),
        ("dns", Some("servers")) => (Icon::new(AnyIcon::Server), up_color()),
        ("dns", _) => (Icon::new(AnyIcon::Globe), up_color()),
        ("outbounds", _) => (Icon::new(AppIcon::Proxies), sky_color()),
        ("endpoints", _) => (Icon::new(AnyIcon::Network), sky_color()),
        ("providers", _) => (Icon::new(AnyIcon::Cloud), teal_color()),
        ("inbounds", _) => (Icon::new(AnyIcon::EthernetPort), green_color()),
        ("log", _) => (Icon::new(AppIcon::Logs), grey_color()),
        ("services", _) => (Icon::new(AnyIcon::Box), grey_color()),
        ("http_clients", _) => (Icon::new(AnyIcon::Link), grey_color()),
        ("certificate" | "certificate_providers", _) => (Icon::new(AnyIcon::ShieldCheck), grey_color()),
        ("experimental", _) => (Icon::new(AnyIcon::FlaskConical), grey_color()),
        ("ntp", _) => (Icon::new(AnyIcon::Clock), grey_color()),
        ("network_namespaces", _) => (Icon::new(AnyIcon::Boxes), grey_color()),
        _ => (Icon::new(AnyIcon::Box), grey_color()),
    }
}

struct Page {
    id: &'static str,
    title: &'static str,
    /// Indexes into the outline's sections.
    sections: Vec<usize>,
}

impl Page {
    fn count(&self, outline: &Outline) -> usize {
        self.sections.iter().flat_map(|&s| &outline.sections[s].lists).map(|l| l.entries.len()).sum()
    }
}

fn pages(outline: &Outline) -> Vec<Page> {
    let index = |key: &str| outline.sections.iter().position(|s| s.key == key);
    let mut pages = vec![Page { id: "summary", title: "概要", sections: Vec::new() }];
    for (id, title, keys) in PAGES {
        let sections: Vec<_> = keys.iter().filter_map(|k| index(k)).collect();
        if !sections.is_empty() {
            pages.push(Page { id, title, sections });
        }
    }
    let rest: Vec<_> = (0..outline.sections.len())
        .filter(|&s| !PAGES.iter().any(|(_, _, keys)| keys.contains(&outline.sections[s].key.as_str())))
        .collect();
    if !rest.is_empty() {
        pages.push(Page { id: "other", title: "其他", sections: rest });
    }
    pages
}

fn page_of(section: &str) -> &'static str {
    PAGES.iter().find(|(_, _, keys)| keys.contains(&section)).map_or("other", |(id, _, _)| id)
}

/// Where a row sits in its rounded group.
#[derive(Clone, Copy)]
struct Edge {
    first: bool,
    last: bool,
}

fn edge(at: usize, len: usize) -> Edge {
    Edge { first: at == 0, last: at + 1 == len }
}

/// What a page shows at a time: one of its lists, or a section's own settings.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    List(usize, usize),
    Settings(usize),
}

fn parts(outline: &Outline, page: &Page) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    for &s in &page.sections {
        parts.extend((0..outline.sections[s].lists.len()).map(|l| Part::List(s, l)));
    }
    parts.extend(page.sections.iter().filter(|&&s| !outline.sections[s].fields.is_empty()).map(|&s| Part::Settings(s)));
    parts
}

/// Whether a page shows its parts one at a time under tabs of their own. "其他" is a handful
/// of small sections, read top to bottom.
fn tabbed(page: &Page, parts: &[Part]) -> bool {
    page.id != "other" && parts.len() > 1
}

/// A part's name, icon and color.
fn part_style(outline: &Outline, part: Part) -> (SharedString, Icon, Hsla) {
    match part {
        Part::List(s, l) => {
            let section = &outline.sections[s];
            let list = &section.lists[l];
            // A top-level list is named by its section.
            let top_level = section.lists.len() == 1 && list.key == section.key;
            let name = if top_level { title(&section.key) } else { title(&list.key) };
            let (icon, color) = style(&section.key, Some(&list.key));
            (name, icon, color)
        }
        Part::Settings(_) => ("设置".into(), Icon::new(AnyIcon::SlidersHorizontal), grey_color()),
    }
}

/// Case-insensitive; `query` is already lowercase.
fn contains(text: &str, query: &str) -> bool {
    text.to_lowercase().contains(query)
}

fn field_matches(field: &Field, query: &str) -> bool {
    match (&field.reference, &field.value) {
        (Some(reference), _) if !reference.tags.is_empty() => reference.tags.iter().any(|t| contains(t, query)),
        (_, Shown::Text(text)) => contains(text, query),
        _ => false,
    }
}

fn item_matches(item: &Item, query: &str) -> bool {
    query.is_empty()
        || item.tag.as_deref().is_some_and(|t| contains(t, query))
        || item.kind.as_deref().is_some_and(|k| contains(k, query))
        || item.fields.iter().any(|f| field_matches(f, query))
}

fn rule_matches(rule: &Rule, query: &str) -> bool {
    query.is_empty() || contains(&rule.action, query) || rule.matches.iter().chain(&rule.targets).chain(&rule.fields).any(|f| field_matches(f, query))
}

/// How many entries of a part the query keeps, and how many there are.
fn part_count(outline: &Outline, part: Part, query: &str) -> (usize, usize) {
    match part {
        Part::List(s, l) => match &outline.sections[s].lists[l].entries {
            Entries::Items(items) => (items.iter().filter(|i| item_matches(i, query)).count(), items.len()),
            Entries::Rules(rules) => (rules.iter().filter(|r| rule_matches(r, query)).count(), rules.len()),
        },
        Part::Settings(s) => {
            let fields = &outline.sections[s].fields;
            (fields.iter().filter(|f| query.is_empty() || contains(&f.key, query) || field_matches(f, query)).count(), fields.len())
        }
    }
}

/// One line of a page's list. Numbers index the outline: section, list, entry.
enum Row {
    Summary,
    /// A section's heading, or a list's.
    Heading(usize, Option<usize>),
    /// A section's own settings.
    Facts(usize),
    Kind(String, usize),
    Item(usize, usize, usize, Edge),
    Rule(usize, usize, usize, Edge),
    Empty,
    End,
}

/// The rows of `shown`, keeping what `kind` and `query` let through. Stacked parts get headings;
/// a part under its own tab is named by the tab.
fn rows(outline: &Outline, shown: &[Part], stacked: bool, kind: Option<&str>, query: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    for &part in shown {
        if !query.is_empty() && part_count(outline, part, query).0 == 0 {
            continue;
        }
        match part {
            Part::Settings(s) => {
                if stacked {
                    rows.push(Row::Heading(s, None));
                }
                rows.push(Row::Facts(s));
            }
            Part::List(s, l) => {
                if stacked {
                    rows.push(Row::Heading(s, Some(l)));
                }
                match &outline.sections[s].lists[l].entries {
                    Entries::Rules(rules) => {
                        let kept: Vec<usize> = (0..rules.len()).filter(|&i| rule_matches(&rules[i], query)).collect();
                        let len = kept.len();
                        rows.extend(kept.into_iter().enumerate().map(|(at, i)| Row::Rule(s, l, i, edge(at, len))));
                    }
                    Entries::Items(items) => {
                        let kept: Vec<usize> = (0..items.len())
                            .filter(|&i| item_matches(&items[i], query) && kind.is_none_or(|k| items[i].kind.as_deref() == Some(k)))
                            .collect();
                        let mut kinds: Vec<Option<&str>> = Vec::new();
                        for &i in &kept {
                            if !kinds.contains(&items[i].kind.as_deref()) {
                                kinds.push(items[i].kind.as_deref());
                            }
                        }
                        // Every item has its kind over it, but a chosen kind is already named by its chip.
                        let grouped = kind.is_none() && kinds.iter().any(Option::is_some);
                        for group in kinds {
                            let members: Vec<usize> = kept.iter().copied().filter(|&i| items[i].kind.as_deref() == group).collect();
                            if grouped {
                                rows.push(Row::Kind(group.unwrap_or("—").to_owned(), members.len()));
                            }
                            let len = members.len();
                            rows.extend(members.into_iter().enumerate().map(|(at, i)| Row::Item(s, l, i, edge(at, len))));
                        }
                    }
                }
            }
        }
    }
    if rows.is_empty() {
        rows.push(Row::Empty);
    }
    rows.push(Row::End);
    rows
}

fn location(outline: &Outline, s: usize, l: usize, index: usize) -> Location {
    let section = &outline.sections[s];
    Location { section: section.key.clone(), list: section.lists[l].key.clone(), index }
}

/// Kinds and how many of each, most first.
fn distribution<'a>(items: impl IntoIterator<Item = &'a Item>) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for kind in items.into_iter().filter_map(|i| i.kind.as_deref()) {
        match counts.iter_mut().find(|(k, _)| k == kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((kind.to_owned(), 1)),
        }
    }
    counts.sort_by_key(|c| std::cmp::Reverse(c.1));
    counts
}

/// What the view shows of the model's preview; anything else the model changes is not its business.
type Seen = Option<(ProfileId, Result<usize, String>, Option<Result<(), String>>)>;

fn seen(model: &Model) -> Seen {
    model.preview.as_ref().map(|p| {
        let outline = p.outline.as_ref().map(|o| Arc::as_ptr(o) as usize).map_err(Clone::clone);
        (p.id, outline, p.check.clone())
    })
}

/// What the rows were built from: the outline, the page, its tab, the kind and the query.
type Built = (usize, &'static str, usize, Option<String>, String);

pub struct PreviewView {
    model: Entity<Model>,
    seen: Seen,
    page: &'static str,
    /// Each tabbed page's tab.
    tab: HashMap<&'static str, usize>,
    /// Only items of this kind, on the current tab.
    kind: Option<String>,
    search: Entity<InputState>,
    /// The search text in lowercase, as the rows were built with it.
    query: String,
    open: HashSet<Location>,
    /// The item a reference jumped to, and a counter that restarts its highlight.
    flash: Option<(Location, usize)>,
    /// The profile the page and the open rows belong to.
    profile: Option<ProfileId>,
    outline: Option<Arc<Outline>>,
    /// The rows of what is shown, and the list laying them out.
    rows: Rc<Vec<Row>>,
    built: Option<Built>,
    list: ListState,
}

impl PreviewView {
    pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, model, cx| {
            let now = seen(model.read(cx));
            if now != this.seen {
                this.seen = now;
                cx.notify();
            }
        })
        .detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索").clean_on_escape());
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let seen = seen(model.read(cx));
        Self {
            model,
            seen,
            page: "summary",
            tab: HashMap::new(),
            kind: None,
            search,
            query: String::new(),
            open: HashSet::new(),
            flash: None,
            profile: None,
            outline: None,
            rows: Rc::default(),
            built: None,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
        }
    }

    /// The page's parts, the ones shown, and whether they are under tabs.
    fn shown(&self, outline: &Outline) -> (Vec<Part>, Vec<Part>, bool) {
        let Some(page) = pages(outline).into_iter().find(|p| p.id == self.page) else { return Default::default() };
        if page.id == "summary" {
            return Default::default();
        }
        let parts = parts(outline, &page);
        let tabbed = tabbed(&page, &parts);
        let shown = if tabbed { vec![parts[self.tab.get(self.page).copied().unwrap_or(0).min(parts.len() - 1)]] } else { parts.clone() };
        (parts, shown, tabbed)
    }

    /// Builds the rows again if what they show changed; the list starts from the top.
    fn build(&mut self, outline: &Arc<Outline>, cx: &App) {
        self.query = self.search.read(cx).value().trim().to_lowercase();
        let tab = self.tab.get(self.page).copied().unwrap_or(0);
        let key = (Arc::as_ptr(outline) as usize, self.page, tab, self.kind.clone(), self.query.clone());
        if self.built.as_ref() == Some(&key) {
            return;
        }
        self.rows = Rc::new(if self.page == "summary" {
            vec![Row::Summary, Row::End]
        } else {
            let (_, shown, tabbed) = self.shown(outline);
            rows(outline, &shown, !tabbed, self.kind.as_deref(), &self.query)
        });
        self.list.reset(self.rows.len());
        self.built = Some(key);
    }

    fn show(&mut self, page: &'static str, cx: &mut Context<Self>) {
        self.page = page;
        self.kind = None;
        cx.notify();
    }

    fn jump(&mut self, to: Location, window: &mut Window, cx: &mut Context<Self>) {
        let Some(outline) = self.outline.clone() else { return };
        // The search could hide what it jumps to.
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.page = page_of(&to.section);
        self.kind = None;
        let (parts, _, tabbed) = self.shown(&outline);
        if tabbed
            && let Some(tab) = parts.iter().position(|&p| match p {
                Part::List(s, l) => location(&outline, s, l, to.index) == to,
                Part::Settings(_) => false,
            })
        {
            self.tab.insert(self.page, tab);
        }
        self.build(&outline, cx);
        let ix = self.rows.iter().position(|row| match *row {
            Row::Item(s, l, i, _) => location(&outline, s, l, i) == to,
            _ => false,
        });
        if let Some(ix) = ix {
            // A little of what comes before, for context.
            self.list.scroll_to(ListOffset { item_ix: ix.saturating_sub(2), offset_in_item: px(0.) });
        }
        let count = self.flash.as_ref().map_or(0, |(_, n)| n + 1);
        self.flash = Some((to, count));
        cx.notify();
    }

    fn toggle(&mut self, at: Location, ix: usize, cx: &mut Context<Self>) {
        if !self.open.remove(&at) {
            self.open.insert(at);
        }
        self.list.remeasure_items(ix..ix + 1);
        cx.notify();
    }

    /// The page's own tabs and the current list's kinds, above the rows.
    fn toolbar(&self, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (parts, shown, tabbed) = self.shown(outline);
        let current = self.tab.get(self.page).copied().unwrap_or(0).min(parts.len().saturating_sub(1));
        let tabs = tabbed.then(|| {
            h_flex().gap_1().children(parts.iter().enumerate().map(|(i, &part)| {
                let (name, icon, color) = part_style(outline, part);
                let (kept, total) = part_count(outline, part, &self.query);
                let count = if self.query.is_empty() { total.to_string() } else { format!("{kept}/{total}") };
                let selected = i == current;
                let page = self.page;
                h_flex()
                    .id(("part", i))
                    .h(px(28.))
                    .px_2p5()
                    .gap_1p5()
                    .rounded_lg()
                    .text_sm()
                    .cursor_pointer()
                    .when(selected, |el| el.bg(color.opacity(0.1)).font_weight(FontWeight::MEDIUM))
                    .when(!selected, |el| el.text_color(theme.muted_foreground).hover(|s| s.bg(theme.foreground.opacity(0.04))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab.insert(page, i);
                        this.kind = None;
                        cx.notify();
                    }))
                    .child(icon.size(px(14.)).text_color(color))
                    .child(name)
                    .child(div().text_xs().font_features(tabular()).text_color(theme.muted_foreground).child(count))
            }))
        });
        // The kinds stay put while searching; their counts follow the query.
        let kinds: Vec<(String, usize)> = match shown.as_slice() {
            [Part::List(s, l)] => match &outline.sections[*s].lists[*l].entries {
                Entries::Items(items) => distribution(items)
                    .into_iter()
                    .map(|(kind, _)| {
                        let n = items.iter().filter(|i| i.kind.as_deref() == Some(kind.as_str()) && item_matches(i, &self.query)).count();
                        (kind, n)
                    })
                    .collect(),
                Entries::Rules(_) => Vec::new(),
            },
            _ => Vec::new(),
        };
        let chips = (kinds.len() > 1).then(|| {
            let total = match shown.as_slice() {
                [part] => part_count(outline, *part, &self.query).0,
                _ => 0,
            };
            let all = chip(("kind", 0usize), None, "全部".into(), total, self.kind.is_none(), theme)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.kind = None;
                    cx.notify();
                }));
            h_flex()
                .id("kinds")
                .overflow_x_scroll()
                .gap_1p5()
                .child(all)
                .children(kinds.into_iter().enumerate().map(|(i, (kind, n))| {
                    let selected = self.kind.as_deref() == Some(kind.as_str());
                    let name = format::outbound_kind(&kind).into();
                    chip(("kind", i + 1), Some(name_color(&kind)), name, n, selected, theme).on_click(cx.listener(move |this, _, _, cx| {
                        this.kind = Some(kind.clone());
                        cx.notify();
                    }))
                }))
        });
        (tabs.is_some() || chips.is_some()).then(|| v_flex().px_4().pt_3().pb_3().gap_2p5().children(tabs).children(chips).into_any_element())
    }
}

impl Render for PreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let m = self.model.read(cx);
        let Some(preview) = &m.preview else { return div().into_any_element() };
        let (id, outline, check) = (preview.id, preview.outline.clone(), preview.check.clone());
        if self.profile != Some(id) {
            self.profile = Some(id);
            self.page = "summary";
            self.tab.clear();
            self.kind = None;
            self.open.clear();
            self.flash = None;
        }
        self.outline = outline.as_ref().ok().cloned();

        let outline = match outline {
            Ok(outline) => outline,
            Err(error) => {
                return card(&theme).p_0().pt_3().gap_0().child(problem("无法解析", &error, &theme)).into_any_element();
            }
        };
        let pages = pages(&outline);
        let selected = pages.iter().position(|p| p.id == self.page).unwrap_or(0);
        let labels: Vec<SharedString> = pages
            .iter()
            .map(|p| match p.count(&outline) {
                0 => p.title.into(),
                n => format!("{} {n}", p.title).into(),
            })
            .collect();
        let ids: Vec<&'static str> = pages.iter().map(|p| p.id).collect();
        let tabs = Segmented::new("preview-pages", labels, selected, cx.listener(move |this, index: &usize, _, cx| this.show(ids[*index], cx)));

        let status = match &check {
            None => capsule(Icon::new(AnyIcon::Clock), "校验中", grey_color()),
            Some(Ok(())) => capsule(Icon::new(IconName::CircleCheck), "校验通过", green_color()),
            Some(Err(_)) => capsule(Icon::new(IconName::CircleX), "校验失败", theme.danger),
        };
        self.page = pages[selected].id;
        self.build(&outline, cx);
        let toolbar = self.toolbar(&outline, &theme, cx);
        let view = cx.entity().downgrade();
        let rows = list(self.list.clone(), move |ix, _, cx| {
            view.update(cx, |this, cx| this.render_row(ix, cx)).unwrap_or_else(|_| div().into_any_element())
        })
        .size_full();
        // The summary has nothing to search.
        let search = (self.page != "summary").then(|| {
            div().w(px(200.)).child(Input::new(&self.search).small().cleanable(true).prefix(Icon::new(AnyIcon::Search).small()))
        });

        card(&theme)
            .id("preview")
            .role(Role::Group)
            .aria_label("配置内容")
            .flex_1()
            .min_h(px(MIN_HEIGHT))
            .p_0()
            .gap_0()
            .child(h_flex().px_4().py_3().gap_3().child(tabs).child(div().flex_1()).children(search).child(status))
            .children(match check {
                Some(Err(error)) => Some(problem("sing-box check", &error, &theme)),
                _ => None,
            })
            .child(div().h(px(1.)).bg(theme.border.opacity(0.6)))
            .children(toolbar)
            .child(div().id("preview-rows").flex_1().min_h_0().child(rows).vertical_scrollbar(&self.list))
            .into_any_element()
    }
}

impl PreviewView {
    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        // The list lays a row out at its content's width unless told otherwise.
        v_flex().w_full().child(self.row_content(ix, cx)).into_any_element()
    }

    fn row_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(outline), Some(row)) = (self.outline.clone(), self.rows.get(ix)) else { return div().into_any_element() };
        let theme = cx.theme().clone();
        let theme = &theme;
        match *row {
            Row::Summary => self.summary(&outline, theme, cx),
            Row::Heading(s, l) => {
                let section = &outline.sections[s];
                let (name, icon, color, count) = match l {
                    None => {
                        let (icon, color) = style(&section.key, None);
                        (title(&section.key), icon, color, None)
                    }
                    Some(l) => {
                        let (name, icon, color) = part_style(&outline, Part::List(s, l));
                        (name, icon, color, Some(part_count(&outline, Part::List(s, l), &self.query).0))
                    }
                };
                heading(icon, color, name, count, theme)
            }
            Row::Facts(s) => {
                let facts = outline.sections[s]
                    .fields
                    .iter()
                    .filter(|f| self.query.is_empty() || contains(&f.key, &self.query) || field_matches(f, &self.query))
                    .map(|f| {
                        let label = div().text_xs().font_family(MONO).text_color(theme.muted_foreground).truncate().child(f.key.clone());
                        (label.into_any_element(), self.value(f, ROW_REFS, &outline, theme, cx))
                    });
                div().px_4().child(fact_strip(facts.collect(), theme)).into_any_element()
            }
            Row::Kind(ref kind, count) => h_flex()
                .px(px(16. + 4.))
                .pt_4()
                .pb_2()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(dot(name_color(kind)).size(px(6.)))
                .child(div().font_weight(FontWeight::MEDIUM).text_color(theme.foreground.opacity(0.7)).child(format::outbound_kind(kind)))
                .child(div().font_features(tabular()).child(count.to_string()))
                .into_any_element(),
            Row::Item(s, l, i, edge) => {
                let Entries::Items(items) = &outline.sections[s].lists[l].entries else { unreachable!() };
                self.item(&items[i], location(&outline, s, l, i), ix, edge, &outline, theme, cx)
            }
            Row::Rule(s, l, i, edge) => {
                let Entries::Rules(rules) = &outline.sections[s].lists[l].entries else { unreachable!() };
                self.rule(&rules[i], location(&outline, s, l, i), ix, edge, &outline, theme, cx)
            }
            Row::Empty => div().py_10().flex().justify_center().text_sm().text_color(theme.muted_foreground).child("没有匹配的条目").into_any_element(),
            Row::End => div().h(px(16.)).into_any_element(),
        }
    }

    fn summary(&self, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let items = |section: &str| match outline.list(section, section).map(|l| &l.entries) {
            Some(Entries::Items(items)) => items.as_slice(),
            _ => &[],
        };
        let count = |section: &str, list: &str| outline.list(section, list).map(|l| l.entries.len());
        let mut tiles = Vec::new();
        let outbounds: Vec<&Item> = items("outbounds").iter().chain(items("endpoints")).collect();
        if !outbounds.is_empty() {
            let (icon, color) = style("outbounds", None);
            let n = outbounds.len().to_string();
            tiles.push(self.tile("outbound", icon, color, "出站", n, composition(&distribution(outbounds), theme), theme, cx));
        }
        if let Some(n) = count("providers", "providers") {
            let (icon, color) = style("providers", None);
            let tags = items("providers").iter().filter_map(|i| i.tag.clone()).collect::<Vec<_>>().join(" · ");
            tiles.push(self.tile("outbound", icon, color, "订阅源", n.to_string(), foot(tags, theme), theme, cx));
        }
        if let Some(n) = count("inbounds", "inbounds") {
            let (icon, color) = style("inbounds", None);
            tiles.push(self.tile("inbound", icon, color, "入站", n.to_string(), composition(&distribution(items("inbounds")), theme), theme, cx));
        }
        if let Some(n) = count("route", "rules") {
            let (icon, color) = style("route", Some("rules"));
            let sets = count("route", "rule_set").map(|n| format!("规则集 {n}")).unwrap_or_default();
            tiles.push(self.tile("route", icon, color, "路由", format!("{n} 条规则"), foot(sets, theme), theme, cx));
        }
        if let Some(n) = count("dns", "rules") {
            let (icon, color) = style("dns", Some("rules"));
            let servers = count("dns", "servers").map(|n| format!("服务器 {n}")).unwrap_or_default();
            tiles.push(self.tile("dns", icon, color, "DNS", format!("{n} 条规则"), foot(servers, theme), theme, cx));
        }

        let field = |section: &str, key: &str| outline.section(section)?.fields.iter().find(|f| f.key == key).cloned();
        let facts: Vec<_> = [
            ("默认出站", field("route", "final")),
            ("默认 DNS", field("dns", "final")),
            ("DNS 策略", field("dns", "strategy")),
            ("日志级别", field("log", "level")),
        ]
        .into_iter()
        .filter_map(|(label, field)| {
            let field = field?;
            let label = div().text_xs().text_color(theme.muted_foreground).child(label);
            Some((label.into_any_element(), self.value(&field, ROW_REFS, outline, theme, cx)))
        })
        .collect();

        v_flex()
            .p_4()
            .gap_4()
            .child(h_flex().flex_wrap().gap_3().children(tiles))
            .when(!facts.is_empty(), |el| el.child(fact_strip(facts, theme)))
            .into_any_element()
    }

    /// A count with its color anchor; opens its page.
    #[allow(clippy::too_many_arguments)]
    fn tile(
        &self,
        page: &'static str,
        icon: Icon,
        color: Hsla,
        label: &'static str,
        count: String,
        foot: AnyElement,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = SharedString::from(format!("tile-{label}"));
        let background = node_background(theme);
        v_flex()
            .id(group.clone())
            .group(group.clone())
            .flex_1()
            .flex_basis(px(TILE_MIN))
            .min_w(px(TILE_MIN))
            .p_3p5()
            .gap_2p5()
            .rounded(px(10.))
            .bg(background)
            .cursor_pointer()
            .hover(|s| s.bg(background.blend(theme.foreground.opacity(0.035))))
            .on_click(cx.listener(move |this, _, _, cx| this.show(page, cx)))
            .child(
                h_flex()
                    .gap_2()
                    .child(badge(icon, color, 26.))
                    .child(div().flex_1().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(label))
                    .child(
                        div()
                            .opacity(0.)
                            .group_hover(group, |s| s.opacity(1.))
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(IconName::ChevronRight).size(px(13.))),
                    ),
            )
            .child(metric(&count, 26., theme.foreground, theme).font_features(tabular()))
            .child(foot)
            .into_any_element()
    }

    fn item(&self, item: &Item, at: Location, ix: usize, edge: Edge, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let label = item.tag.clone().or_else(|| item.kind.clone()).unwrap_or_default();
        // What says most about it: required values, then the other plain values in order; for a
        // group with none, its references.
        let plain = |f: &&Field| f.reference.is_none() && matches!(&f.value, Shown::Text(t) if t != "true" && t != "false");
        let mut values: Vec<String> = item.required.iter().filter(plain).map(text).collect();
        values.extend(item.fields.iter().filter(plain).filter(|f| !item.required.iter().any(|r| r.key == f.key)).map(text));
        values.truncate(ROW_VALUES);
        if values.is_empty() {
            values = item
                .links
                .iter()
                .filter_map(|f| f.reference.as_ref().map(|r| (f, r)))
                .map(|(f, r)| match r.tags.as_slice() {
                    [one] => format!("{} {one}", f.key),
                    many => format!("{} {}", f.key, many.len()),
                })
                .collect();
        }
        let refs = item.links.first().map(|f| self.value(f, ROW_REFS, outline, theme, cx));
        let line = h_flex()
            .gap_3()
            .child(avatar(&label, 28.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(label))
                    .when(!values.is_empty(), |el| el.child(div().text_xs().text_color(theme.muted_foreground).truncate().child(values.join("  ·  ")))),
            )
            .children(refs.map(|refs| div().flex_shrink_0().child(refs)));
        self.row(line, &item.fields, at, ix, edge, outline, theme, cx)
    }

    fn rule(&self, rule: &Rule, at: Location, ix: usize, edge: Edge, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let matches: Vec<AnyElement> = if rule.matches.is_empty() {
            vec![div().text_xs().text_color(theme.muted_foreground).child("任意").into_any_element()]
        } else {
            rule.matches
                .iter()
                .map(|f| {
                    h_flex()
                        .flex_shrink_0()
                        .max_w(px(320.))
                        .gap_1p5()
                        .overflow_hidden()
                        .text_xs()
                        .child(key_label(f.key.clone(), theme))
                        .child(div().min_w_0().truncate().child(self.value(f, 2, outline, theme, cx)))
                        .into_any_element()
                })
                .collect()
        };
        // Darker than the avatars' colors: it is text on white, not a tint.
        let action = { let c = name_color(&rule.action); hsla(c.h, 0.6, 0.42, 1.) };
        let targets: Vec<AnyElement> = rule.targets.iter().map(|f| self.value(f, ROW_REFS, outline, theme, cx)).collect();
        let line = h_flex()
            .gap_3()
            .child(
                div()
                    .w(px(28.))
                    .flex_shrink_0()
                    .text_xs()
                    .font_family(MONO)
                    .text_color(theme.muted_foreground.opacity(0.7))
                    .child((at.index + 1).to_string()),
            )
            .child(h_flex().flex_1().min_w_0().gap_4().overflow_hidden().children(matches))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .text_xs()
                    .child(div().text_color(action).font_family(MONO).font_weight(FontWeight::MEDIUM).child(rule.action.clone()))
                    .when(!targets.is_empty(), |el| el.child(div().text_color(theme.muted_foreground.opacity(0.6)).child("→")))
                    .children(targets),
            );
        self.row(line, &rule.fields, at, ix, edge, outline, theme, cx)
    }

    /// A row of a rounded group, opening to every field it sets.
    #[allow(clippy::too_many_arguments)]
    fn row(&self, line: Div, fields: &[Field], at: Location, ix: usize, edge: Edge, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        // Nothing set beyond its type and tag: nothing to open.
        let openable = !fields.is_empty();
        let open = openable && self.open.contains(&at);
        let id = SharedString::from(format!("{}.{}.{}", at.section, at.list, at.index));
        let flash = self.flash.as_ref().filter(|(l, _)| *l == at).map(|(_, n)| *n);
        let toggle = at.clone();
        let background = theme.foreground.opacity(0.018);
        let radius = px(10.);
        let line = line
            .id(id.clone())
            .px_3()
            .py_2p5()
            .min_h(px(40.))
            .when(edge.first, |el| el.rounded_t(radius))
            .when(edge.last && !open, |el| el.rounded_b(radius))
            .when(openable, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(theme.foreground.opacity(0.03)))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(toggle.clone(), ix, cx)))
            })
            .child(
                Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                    .size(px(13.))
                    .text_color(theme.muted_foreground.opacity(0.6))
                    // Kept for the column's width, so the rows' right edges line up.
                    .when(!openable, |el| el.invisible()),
            );
        let sky = sky_color();
        let border = theme.border.opacity(0.7);
        v_flex()
            .relative()
            .mx_4()
            .bg(background)
            .border_x_1()
            .border_color(border)
            .when(edge.first, |el| el.border_t_1().rounded_t(radius))
            .when(edge.last, |el| el.border_b_1().rounded_b(radius))
            .when(!edge.first, |el| {
                el.child(div().absolute().top_0().left(px(TEXT_INSET)).right_0().h(px(1.)).bg(theme.border.opacity(0.5)))
            })
            .child(line)
            .when(open, |el| {
                el.child(
                    h_flex()
                        .flex_wrap()
                        .items_start()
                        .mx_3()
                        .mb_3()
                        .px_3()
                        .py_2p5()
                        .rounded_lg()
                        .bg(theme.background)
                        .children(fields.iter().map(|f| {
                            v_flex()
                                .w(relative(0.5))
                                .min_w(px(240.))
                                .py_1p5()
                                .pr_4()
                                .gap_0p5()
                                .child(div().text_xs().font_family(MONO).text_color(theme.muted_foreground).child(f.key.clone()))
                                .child(div().text_xs().whitespace_normal().child(self.value(f, usize::MAX, outline, theme, cx)))
                        })),
                )
            })
            .children(flash.map(|n| {
                div()
                    .absolute()
                    .inset_0()
                    .when(edge.first, |el| el.rounded_t(radius))
                    .when(edge.last, |el| el.rounded_b(radius))
                    .with_animation((id, n), Animation::new(Duration::from_millis(1600)), move |el, t| el.bg(sky.opacity(0.16 * (1. - t * t))))
            }))
            .into_any_element()
    }

    /// A field's value; references are chips that jump to what they name, red when it is not there.
    fn value(&self, field: &Field, limit: usize, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(reference) = field.reference.as_ref().filter(|r| !r.tags.is_empty()) else {
            return div().child(text(field)).into_any_element();
        };
        let shown = reference.tags.iter().take(limit).enumerate().map(|(j, tag)| {
            let target = outline.find(&reference.kind, tag);
            let color = if target.is_some() { sky_color() } else { theme.danger };
            let chip = div()
                .id(SharedString::from(format!("{}-{j}", field.key)))
                .flex_shrink_0()
                .max_w(px(160.))
                .px_1p5()
                .py_0p5()
                .rounded_md()
                .bg(color.opacity(0.1))
                .text_color(color)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(tag.clone());
            match target {
                Some(target) => chip
                    .cursor_pointer()
                    .hover(|s| s.bg(color.opacity(0.18)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.jump(target.clone(), window, cx);
                    }))
                    .into_any_element(),
                None => chip.into_any_element(),
            }
        });
        let more = reference.tags.len().saturating_sub(limit);
        h_flex()
            .when(limit == usize::MAX, |el| el.flex_wrap().gap_y_1())
            .gap_x_1p5()
            .children(shown)
            .when(more > 0, |el| el.child(div().flex_shrink_0().text_xs().text_color(theme.muted_foreground).child(format!("+{more}"))))
            .into_any_element()
    }
}

fn text(field: &Field) -> String {
    match &field.value {
        Shown::Text(text) => text.clone(),
        Shown::Objects(n) => format!("{n} 项"),
    }
}

/// A section's or a list's heading: its icon, its name, how many.
fn heading(icon: Icon, color: Hsla, name: SharedString, count: Option<usize>, theme: &Theme) -> AnyElement {
    h_flex()
        .px_4()
        .pt_5()
        .pb_2p5()
        .gap_2p5()
        .child(badge(icon, color, 24.))
        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(name))
        .children(count.map(|n| {
            div()
                .px_1p5()
                .rounded_full()
                .bg(theme.foreground.opacity(0.06))
                .text_xs()
                .font_features(tabular())
                .text_color(theme.muted_foreground)
                .child(n.to_string())
        }))
        .into_any_element()
}

/// Labels over values in cells side by side, wrapping when narrow.
fn fact_strip(facts: Vec<(AnyElement, AnyElement)>, theme: &Theme) -> AnyElement {
    h_flex()
        .flex_wrap()
        .rounded(px(10.))
        .border_1()
        .border_color(theme.border.opacity(0.7))
        .overflow_hidden()
        .children(facts.into_iter().enumerate().map(|(i, (label, value))| {
            // Its own id scope: two facts may name the same key (`route.final`, `dns.final`).
            v_flex()
                .id(("fact", i))
                .flex_1()
                .flex_basis(px(TILE_MIN))
                .min_w(px(TILE_MIN))
                .px_4()
                .py_3()
                .gap_1()
                .when(i > 0, |el| el.border_l_1().border_color(theme.border.opacity(0.6)))
                .child(label)
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).min_w_0().truncate().child(value))
        }))
        .into_any_element()
}

/// How a count splits by kind: a segmented bar and the top two.
fn composition(kinds: &[(String, usize)], theme: &Theme) -> AnyElement {
    let total: usize = kinds.iter().map(|(_, n)| n).sum::<usize>().max(1);
    v_flex()
        .gap_1p5()
        .child(
            h_flex()
                .h(px(4.))
                .gap(px(1.5))
                .rounded_full()
                .overflow_hidden()
                .children(kinds.iter().map(|(kind, n)| div().h_full().w(relative(*n as f32 / total as f32)).bg(name_color(kind)))),
        )
        .child(
            h_flex()
                .gap_2p5()
                .overflow_hidden()
                .text_xs()
                .text_color(theme.muted_foreground)
                .children(kinds.iter().take(2).map(|(kind, n)| {
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .child(dot(name_color(kind)).size(px(6.)))
                        .child(format::outbound_kind(kind))
                        .child(div().font_features(tabular()).child(n.to_string()))
                })),
        )
        .into_any_element()
}

/// A tile's last line, as tall as a composition, so tiles in a row end level.
fn foot(text: String, theme: &Theme) -> AnyElement {
    div()
        .h(px(4. + 6. + 16.))
        .flex()
        .items_end()
        .child(div().min_w_0().text_xs().text_color(theme.muted_foreground).truncate().child(text))
        .into_any_element()
}

/// A field name on grey, before its value.
fn key_label(key: String, theme: &Theme) -> Div {
    div().flex_shrink_0().px_1().rounded_sm().bg(theme.foreground.opacity(0.06)).font_family(MONO).text_color(theme.muted_foreground).child(key)
}

/// A kind to filter by: its dot, its name, how many; the selected one tinted.
fn chip(id: impl Into<gpui_kit::ElementId>, color: Option<Hsla>, name: SharedString, count: usize, selected: bool, theme: &Theme) -> gpui_kit::Stateful<Div> {
    let sky = sky_color();
    h_flex()
        .id(id)
        .flex_shrink_0()
        .h(px(24.))
        .px_2p5()
        .gap_1p5()
        .rounded_full()
        .border_1()
        .text_xs()
        .cursor_pointer()
        .when(selected, |el| el.bg(sky.opacity(0.1)).border_color(sky.opacity(0.35)).text_color(sky).font_weight(FontWeight::MEDIUM))
        .when(!selected, |el| el.border_color(theme.border).text_color(theme.foreground.opacity(0.75)).hover(|s| s.bg(theme.foreground.opacity(0.04))))
        .children(color.map(|c| dot(c).size(px(6.))))
        .child(name)
        .child(div().font_features(tabular()).text_color(if selected { sky } else { theme.muted_foreground }).child(count.to_string()))
}

/// A state on a tint of its color, with its icon.
fn capsule(icon: Icon, label: &'static str, color: Hsla) -> AnyElement {
    h_flex()
        .h(px(24.))
        .px_2p5()
        .gap_1p5()
        .rounded_full()
        .bg(color.opacity(0.1))
        .text_color(color)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(icon.size(px(13.)))
        .child(label)
        .into_any_element()
}

/// What went wrong, under the tabs.
fn problem(label: &'static str, text: &str, theme: &Theme) -> AnyElement {
    let danger: Hsla = theme.danger;
    v_flex()
        .mx_4()
        .mb_3()
        .p_3()
        .gap_1()
        .rounded_lg()
        .bg(danger.opacity(0.06))
        .border_1()
        .border_color(danger.opacity(0.15))
        .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(danger).child(label))
        .child(div().text_xs().font_family(MONO).text_color(theme.foreground.opacity(0.8)).whitespace_normal().child(text.to_owned()))
        .into_any_element()
}
