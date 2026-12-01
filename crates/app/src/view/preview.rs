//! The selected profile laid out by the bundled core's schema:
//! the summary strip, and under it the page of the tile picked, items grouped by type. References
//! jump to what they name. A page is a flat list of rows, laid out only where visible. The
//! overview's card holds the strip and the page; on the profiles page the strip is in the current
//! profile's card and the page takes the list's place.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use app_state::format;
use app_state::outline::{Entries, Field, Item, Location, Outline, Rule, Shown};
use app_state::profiles::{DEFAULT_ID, ProfileId};
use gpui_kit::base::motion::{MotionReveal, Spring, Transition, spring, transition};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Icon, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, Context, Div, ElementId, Entity, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, KeyDownEvent, ListAlignment, ListOffset, ListSizingBehavior, ListState, ParentElement, Render, Role, SharedString,
    SpringAnimation, StatefulInteractiveElement, Styled, Toggled, Window, canvas, div, hsla, list, px, radians, relative,
};

use super::summary::{Tile, strip};
use super::widgets::{FOCUS_RING_ROOM, Pressable, RingRoom, amber_color, avatar, badge, card, dot, name_color, sky_color, tabular, teal_color, ui_spring, up_color};
use crate::assets::AppIcon;
use crate::model::Model;

/// References shown in a row before "+N".
const ROW_REFS: usize = 3;
/// Values on an item's second line.
const ROW_VALUES: usize = 4;
/// The narrowest a fact gets before the row wraps.
const TILE_MIN: f32 = 140.;
/// Where a row's text starts in its group: past the avatar or the number. Dividers start here.
const TEXT_INSET: f32 = 12. + 28. + 12.;

fn fold_motion() -> Spring {
    Spring::new(Duration::from_millis(240))
}

/// Pages: id and the top-level keys on it. The rest go to "other".
const PAGES: &[(&str, &[&str])] = &[
    ("outbound", &["outbounds", "endpoints", "providers"]),
    ("route", &["route"]),
    ("dns", &["dns"]),
    ("inbound", &["inbounds"]),
];

pub(super) fn green_color() -> Hsla {
    super::widgets::good_color()
}

pub(super) fn grey_color() -> Hsla {
    gpui_kit::rgb(0x8a8f98).into()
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
        ("route", Some("rule_set")) => (Icon::new(AppIcon::Stack), amber_color()),
        ("route", _) => (Icon::new(AppIcon::Route), amber_color()),
        ("dns", Some("servers")) => (Icon::new(AppIcon::Server), up_color()),
        ("dns", _) => (Icon::new(AppIcon::Globe), up_color()),
        ("outbounds", _) => (Icon::new(AppIcon::Proxies), sky_color()),
        ("endpoints", _) => (Icon::new(AppIcon::Network), sky_color()),
        ("providers", _) => (Icon::new(AppIcon::Cloud), teal_color()),
        ("inbounds", _) => (Icon::new(AppIcon::Plugs), green_color()),
        ("log", _) => (Icon::new(AppIcon::Logs), grey_color()),
        ("services", _) => (Icon::new(AppIcon::Core), grey_color()),
        ("http_clients", _) => (Icon::new(AppIcon::Link), grey_color()),
        ("certificate" | "certificate_providers", _) => (Icon::new(AppIcon::System), grey_color()),
        ("experimental", _) => (Icon::new(AppIcon::Flask), grey_color()),
        ("ntp", _) => (Icon::new(AppIcon::Clock), grey_color()),
        ("network_namespaces", _) => (Icon::new(AppIcon::Cube), grey_color()),
        _ => (Icon::new(AppIcon::Core), grey_color()),
    }
}

struct Page {
    id: &'static str,
    /// Indexes into the outline's sections.
    sections: Vec<usize>,
}

fn pages(outline: &Outline) -> Vec<Page> {
    let index = |key: &str| outline.sections.iter().position(|s| s.key == key);
    let mut pages = Vec::new();
    for (id, keys) in PAGES {
        let sections: Vec<_> = keys.iter().filter_map(|k| index(k)).collect();
        if !sections.is_empty() {
            pages.push(Page { id, sections });
        }
    }
    let rest: Vec<_> = (0..outline.sections.len())
        .filter(|&s| !PAGES.iter().any(|(_, keys)| keys.contains(&outline.sections[s].key.as_str())))
        .collect();
    if !rest.is_empty() {
        pages.push(Page { id: "other", sections: rest });
    }
    pages
}

fn page_of(section: &str) -> &'static str {
    PAGES.iter().find(|(_, keys)| keys.contains(&section)).map_or("other", |(id, _)| id)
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
        Part::Settings(_) => ("设置".into(), Icon::new(AppIcon::Sliders), grey_color()),
    }
}

/// How many entries a part has.
fn part_count(outline: &Outline, part: Part) -> usize {
    match part {
        Part::List(s, l) => match &outline.sections[s].lists[l].entries {
            Entries::Items(items) => items.len(),
            Entries::Rules(rules) => rules.len(),
        },
        Part::Settings(s) => outline.sections[s].fields.len(),
    }
}

/// One line of a page's list. Numbers index the outline: section, list, entry.
enum Row {
    /// A section's heading, or a list's.
    Heading(usize, Option<usize>),
    /// A section's own settings.
    Facts(usize),
    Kind(String, usize),
    Item(usize, usize, usize, Edge),
    Rule(usize, usize, usize, Edge),
    End,
}

/// The rows of `shown`, keeping what `kind` lets through. Stacked parts get headings; a part
/// under its own tab is named by the tab.
fn rows(outline: &Outline, shown: &[Part], stacked: bool, kind: Option<&str>) -> Vec<Row> {
    let mut rows = Vec::new();
    for &part in shown {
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
                        let len = rules.len();
                        rows.extend((0..len).map(|i| Row::Rule(s, l, i, edge(i, len))));
                    }
                    Entries::Items(items) => {
                        let kept: Vec<usize> = (0..items.len()).filter(|&i| kind.is_none_or(|k| items[i].kind.as_deref() == Some(k))).collect();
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

/// Whether the list offers to filter by kind: when it has more than one.
fn filters_kinds(kinds: &[(String, usize)]) -> bool {
    kinds.len() > 1
}

/// The kind filter after the preview changes: none for another profile, or once the list no
/// longer offers `kind` among `kinds`.
fn kept_kind(kind: Option<String>, same_profile: bool, kinds: &[(String, usize)]) -> Option<String> {
    kind.filter(|kind| same_profile && filters_kinds(kinds) && kinds.iter().any(|(k, _)| k == kind))
}

/// What the view shows of the model's preview; anything else the model changes is not its business.
type Seen = Option<(ProfileId, Result<usize, app_state::Error>, Option<Result<(), app_state::Error>>)>;

fn seen(model: &Model) -> Seen {
    model.preview.as_ref().map(|p| {
        let outline = p.outline.as_ref().map(|o| Arc::as_ptr(o) as usize).map_err(Clone::clone);
        (p.id, outline, p.check.clone())
    })
}

/// What the rows were built from: the outline, the page, its tab and the kind.
type Built = (usize, Option<&'static str>, usize, Option<String>);

/// Where a preview is shown.
#[derive(Clone, Copy, PartialEq)]
pub enum Host {
    Overview,
    Profiles,
}

pub struct PreviewView {
    model: Entity<Model>,
    host: Host,
    seen: Seen,
    /// The page of the tile picked; `None`: only the strip.
    page: Option<&'static str>,
    /// Keep the current content mounted while it folds or fades away.
    closing: bool,
    next: Option<(&'static str, usize)>,
    available_height: Rc<Cell<f32>>,
    strip_height: Rc<Cell<f32>>,
    page_height: Rc<Cell<f32>>,
    /// Each tabbed page's tab.
    tab: HashMap<&'static str, usize>,
    tab_focus: super::widgets::TabFocus,
    /// Only items of this kind, on the current tab.
    kind: Option<String>,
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
    /// The list's width when last laid out; rows are given it (see `render_row`).
    row_width: gpui_kit::Pixels,
    /// Takes Esc, which closes the page.
    focus: FocusHandle,
}

impl PreviewView {
    pub fn new(model: Entity<Model>, host: Host, cx: &mut Context<Self>) -> Self {
        cx.observe(&model, |this, model, cx| {
            let now = seen(model.read(cx));
            if now != this.seen {
                this.seen = now;
                this.sync(cx);
                cx.notify();
            }
        })
        .detach();
        let seen = seen(model.read(cx));
        let mut this = Self {
            model,
            host,
            seen,
            page: None,
            closing: false,
            next: None,
            available_height: Rc::default(),
            strip_height: Rc::default(),
            page_height: Rc::default(),
            tab: HashMap::new(),
            tab_focus: Default::default(),
            kind: None,
            open: HashSet::new(),
            flash: None,
            profile: None,
            outline: None,
            rows: Rc::default(),
            built: None,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            row_width: px(0.),
            focus: cx.focus_handle(),
        };
        this.sync(cx);
        this
    }

    /// Follows the model's preview: another profile starts on its first tabs, with nothing open;
    /// a page it does not have closes.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let Some(preview) = &m.preview else {
            self.outline = None;
            self.built = None;
            return;
        };
        let (id, outline) = (preview.id, preview.outline.as_ref().ok().cloned());
        let same = self.profile == Some(id);
        if !same {
            self.profile = Some(id);
            self.tab.clear();
            self.open.clear();
            self.flash = None;
            self.next = None;
        }
        self.outline = outline;
        if self.outline.is_none() {
            self.built = None;
        }
        if let Some(page) = self.page
            && !self.outline.as_ref().is_some_and(|outline| pages(outline).iter().any(|p| p.id == page))
        {
            self.page = None;
            self.closing = false;
            self.next = None;
        }
        let kinds = self.outline.as_ref().map(|outline| self.list_kinds(outline)).unwrap_or_default();
        self.kind = kept_kind(self.kind.take(), same, &kinds);
    }

    /// A page is open, in place of what is under the strip.
    pub fn is_open(&self) -> bool {
        self.page.is_some() && self.outline.is_some()
    }

    /// The tile of the open page: on the outbound page, the providers' when it shows them.
    pub fn tile(&self) -> Option<Tile> {
        if self.closing { return None; }
        let outline = self.outline.as_ref()?;
        let page = self.next.map(|(page, _)| page).or(self.page)?;
        Some(match page {
            "outbound" => {
                let page = pages(outline).into_iter().find(|p| p.id == page)?;
                let parts = parts(outline, &page);
                let tab = self.next.map(|(_, tab)| tab).unwrap_or_else(|| self.tab.get(page.id).copied().unwrap_or(0));
                match parts.get(tab) {
                    Some(Part::List(s, _)) if outline.sections[*s].key == "providers" => Tile::Providers,
                    _ => Tile::Outbounds,
                }
            }
            "inbound" => Tile::Inbounds,
            "route" => Tile::Route,
            "dns" => Tile::Dns,
            _ => Tile::Other,
        })
    }

    /// Opens a tile's page, or closes it if it is the one open.
    pub fn toggle(&mut self, tile: Tile, window: &mut Window, cx: &mut Context<Self>) {
        if self.tile() == Some(tile) {
            self.close(cx);
            return;
        }
        let page = tile.page();
        let mut tab = self.tab.get(page).copied().unwrap_or(0);
        // Outbounds and providers share a page: each opens on its own tab.
        if let Some(outline) = self.outline.clone()
            && let Some(page) = pages(&outline).into_iter().find(|p| p.id == page)
        {
            let parts = parts(&outline, &page);
            let providers = |part: &Part| matches!(*part, Part::List(s, _) if outline.sections[s].key == "providers");
            let at = match tile {
                Tile::Providers => parts.iter().position(providers),
                Tile::Outbounds => parts.iter().position(|p| !providers(p)),
                _ => None,
            };
            if let Some(at) = at {
                tab = at;
            }
        }
        self.navigate(page, tab);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn navigate(&mut self, page: &'static str, tab: usize) {
        self.closing = false;
        if self.page.is_none() {
            self.page = Some(page);
            self.tab.insert(page, tab);
            self.kind = None;
        } else if self.page == Some(page) && self.tab.get(page).copied().unwrap_or(0) == tab {
            self.next = None;
        } else {
            self.next = Some((page, tab));
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.closing = self.page.is_some();
        self.next = None;
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            self.close(cx);
        }
    }

    /// The page's parts, the ones shown, and whether they are under tabs.
    fn shown(&self, outline: &Outline) -> (Vec<Part>, Vec<Part>, bool) {
        let Some(page) = self.page.and_then(|id| pages(outline).into_iter().find(|p| p.id == id)) else { return Default::default() };
        let parts = parts(outline, &page);
        let tabbed = tabbed(&page, &parts);
        let shown = if tabbed { vec![parts[self.tab.get(page.id).copied().unwrap_or(0).min(parts.len() - 1)]] } else { parts.clone() };
        (parts, shown, tabbed)
    }

    /// Builds the rows again if what they show changed; the list starts from the top.
    fn build(&mut self, outline: &Arc<Outline>) {
        let tab = self.page.and_then(|page| self.tab.get(page)).copied().unwrap_or(0);
        let key = (Arc::as_ptr(outline) as usize, self.page, tab, self.kind.clone());
        if self.built.as_ref() == Some(&key) {
            return;
        }
        self.rows = Rc::new(if self.page.is_none() {
            Vec::new()
        } else {
            let (_, shown, tabbed) = self.shown(outline);
            rows(outline, &shown, !tabbed, self.kind.as_deref())
        });
        self.list.reset_with_uniform_height(self.rows.len(), px(52.));
        self.built = Some(key);
    }

    fn jump(&mut self, to: Location, cx: &mut Context<Self>) {
        let Some(outline) = self.outline.clone() else { return };
        let page = page_of(&to.section);
        self.closing = false;
        self.next = None;
        self.page = Some(page);
        self.kind = None;
        let (parts, _, tabbed) = self.shown(&outline);
        if tabbed
            && let Some(tab) = parts.iter().position(|&p| match p {
                Part::List(s, l) => location(&outline, s, l, to.index) == to,
                Part::Settings(_) => false,
            })
        {
            self.tab.insert(page, tab);
        }
        self.build(&outline);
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

    fn expand(&mut self, at: Location, ix: usize, cx: &mut Context<Self>) {
        if !self.open.remove(&at) {
            self.open.insert(at);
        }
        self.list.remeasure_items(ix..ix + 1);
        cx.notify();
    }

    /// The page's own tabs, above the kinds.
    fn tabs(&self, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let (parts, _, tabbed) = self.shown(outline);
        let page = self.page?;
        let current = self.tab.get(page).copied().unwrap_or(0).min(parts.len().saturating_sub(1));
        let shown = self.next.filter(|(next, _)| *next == page).map_or(current, |(_, tab)| tab);
        let focus = self.tab_focus.handles(parts.len(), shown, cx);
        let (ring, total) = (theme.ring, parts.len());
        tabbed.then(|| {
            h_flex().gap_1().children(parts.iter().enumerate().map(|(i, &part)| {
                let (name, icon, color) = part_style(outline, part);
                let count = part_count(outline, part).to_string();
                let selected = i == shown;
                let keys = focus.clone();
                h_flex()
                    .id(("part", i))
                    .track_focus(&focus[i])
                    .focus_visible(move |s| s.shadow(super::widgets::focus_halo(ring)))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        let Some(next) = super::widgets::tab_key(&event.keystroke.key, i, total, false) else { return };
                        window.focus(&keys[next], cx);
                        this.navigate(page, next);
                        cx.notify();
                        cx.stop_propagation();
                    }))
                    .role(Role::Tab)
                    .aria_label(name.clone())
                    .aria_selected(selected)
                    .h(px(28.))
                    .px_2p5()
                    .gap_1p5()
                    .rounded(px(super::widgets::CONTROL_RADIUS))
                    .text_sm()
                    .cursor_pointer()
                    .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
                    .when(!selected, |el| el.text_color(theme.muted_foreground).hover(|s| s.bg(theme.list_hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.navigate(page, i);
                        cx.notify();
                    }))
                    .child(icon.size(px(14.)).text_color(color))
                    .child(name)
                    .child(div().text_xs().font_features(tabular()).text_color(theme.muted_foreground).child(count))
                    .with_spring(("part-selection", i), SpringAnimation::new(ui_spring()).to(if selected { 1_f32 } else { 0. }), move |el, v| {
                        el.bg(color.opacity(0.1 * v.clamp(0., 1.)))
                    })
            }))
        })
    }

    /// The open page under the summary strip: a divider, the header and the kinds, the rows.
    fn page_body(&self, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> Div {
        v_flex()
            .child(div().flex_shrink_0().h(px(1.)).bg(super::widgets::hairline(theme)))
            .children(self.head(outline, theme, cx))
            .child(self.rows(cx))
    }

    /// The tabs and the kinds, if the page has any, in the card the rows are in.
    fn head(&self, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let tabs = self.tabs(outline, theme, cx);
        let kinds = self.kinds(outline, theme, cx);
        (tabs.is_some() || kinds.is_some()).then(|| v_flex().flex_shrink_0().px_4().pt_3().gap_2p5().children(tabs).children(kinds))
    }

    /// The kinds of the one list shown, most first; none when it is not one list of items.
    fn list_kinds(&self, outline: &Outline) -> Vec<(String, usize)> {
        let (_, shown, _) = self.shown(outline);
        match shown.as_slice() {
            [Part::List(s, l)] => match &outline.sections[*s].lists[*l].entries {
                Entries::Items(items) => distribution(items),
                Entries::Rules(_) => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The current list's kinds, above its rows.
    fn kinds(&self, outline: &Outline, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, shown, _) = self.shown(outline);
        let kinds = self.list_kinds(outline);
        let chips = filters_kinds(&kinds).then(|| {
            let total = match shown.as_slice() {
                [part] => part_count(outline, *part),
                _ => 0,
            };
            let all = chip(("kind", 0usize), None, "全部".into(), total, self.kind.is_none(), theme)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.kind = None;
                    cx.notify();
                }));
            h_flex()
                .flex_wrap()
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
        chips.map(IntoElement::into_any_element)
    }

    /// The open page's rows, in a list that lays out only what is visible.
    fn rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let rows = list(self.list.clone(), move |ix, window, cx| {
            view.update(cx, |this, cx| this.render_row(ix, window, cx)).unwrap_or_else(|_| div().into_any_element())
        })
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .w_full()
        .min_h_0();
        v_flex().id("preview-rows").min_h_0().overflow_hidden().child(rows).vertical_scrollbar(&self.list).into_any_element()
    }
}

impl Render for PreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let m = self.model.read(cx);
        let Some(preview) = &m.preview else { return div().into_any_element() };
        let (error, check) = (preview.outline.as_ref().err().cloned(), preview.check.clone());
        // One live list: finish the short fade before replacing its rows and scroll state.
        let opacity = transition(
            "preview-content-opacity", if self.next.is_some() { 0_f32 } else { 1. },
            Transition::new(Duration::from_millis(90)), window, cx,
        );
        if opacity <= 0.001 && let Some((page, tab)) = self.next.take() {
            self.page = Some(page);
            self.tab.insert(page, tab);
            self.kind = None;
            cx.notify();
            window.request_animation_frame();
        }
        let chrome = self.strip_height.get() + 2.;
        let limit = (self.available_height.get() - chrome).max(0.);
        let target = if self.closing || self.page.is_none() { 0. } else { self.page_height.get().min(limit) };
        let height = spring("preview-page-height", target, fold_motion().with_epsilon(0.5), window, cx);
        if self.closing && height <= 0.5 {
            self.page = None;
            self.closing = false;
            self.kind = None;
            self.page_height.set(0.);
            cx.notify();
        }
        if let Some(outline) = self.outline.clone() {
            self.build(&outline);
        }
        self.row_width = self.list.viewport_bounds().size.width;
        let open = self.is_open().then(|| self.outline.clone()).flatten();
        let root = |el: gpui_kit::Stateful<Div>, cx: &mut Context<Self>| el.track_focus(&self.focus).on_key_down(cx.listener(Self::on_key));
        // Measure at the full available height, independently of the clipping box. Otherwise a
        // shrinking viewport would reflow the virtual list on every frame and move its scroll.
        let panel = |body: Div| {
            v_flex().min_h_0().h(px(height.max(0.))).overflow_hidden().child(
                v_flex().flex_shrink_0().w_full().h(px(limit)).child(
                    body.relative().min_h_0().max_h_full().opacity(opacity).child(measure_height(self.page_height.clone())),
                ),
            )
        };

        let content = match self.host {
            Host::Overview => {
                let card = card(&theme).id("preview").role(Role::Group).aria_label("配置内容").min_h_0().max_h_full().p_0().gap_0().overflow_hidden();
                if let Some(error) = error {
                    return card.pt_3().child(problem(unreadable(&error), &error, &theme)).into_any_element();
                }
                let Some(outline) = self.outline.clone() else { return div().into_any_element() };
                let strip = strip(&outline.summary(), self.tile(), &cx.entity(), &theme);
                let failed = match check {
                    Some(Err(error)) => Some(div().flex_shrink_0().pt_3().child(problem("配置校验失败", &error, &theme))),
                    _ => None,
                };
                let page = open.map(|outline| panel(self.page_body(&outline, &theme, cx)));
                let summary = v_flex().relative().flex_shrink_0().child(strip).children(failed)
                    .child(measure_height(self.strip_height.clone()));
                root(card.child(summary).children(page), cx).into_any_element()
            }
            Host::Profiles => {
                let Some(outline) = open else { return div().into_any_element() };
                let page = panel(self.page_body(&outline, &theme, cx));
                root(v_flex().id("preview").role(Role::Group).aria_label("配置内容").min_h_0().child(page), cx).into_any_element()
            }
        };
        // On the profiles page the page sits in the current profile's card: the column around that
        // card is measured instead, and the card's own strip is the chrome.
        let overview = self.host == Host::Overview;
        v_flex().relative().min_h_0().w_full()
            .when(overview, |el| el.flex_1())
            .child(content)
            .when(overview, |el| el.child(measure_height(self.available_height.clone())))
            .into_any_element()
    }
}

impl PreviewView {
    /// The profiles page measures with these: the column the card is in, and the card's own part
    /// above the page.
    pub fn measures(&self) -> (Rc<Cell<f32>>, Rc<Cell<f32>>) {
        (self.available_height.clone(), self.strip_height.clone())
    }
}

/// Read the laid-out height without adding a layout child or intercepting input.
pub(super) fn measure_height(height: Rc<Cell<f32>>) -> impl IntoElement {
    canvas(move |bounds, window, _| {
        let measured = f32::from(bounds.size.height);
        if (height.get() - measured).abs() > 0.5 {
            height.set(measured);
            window.refresh();
        }
    }, |_, _, _, _| {}).absolute().inset_0()
}

impl PreviewView {
    fn render_row(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The first row starts as far below what is above it whatever it is; headings and kinds
        // bring their own space.
        let spaced = matches!(self.rows.get(ix), Some(Row::Heading(..) | Row::Kind(..)));
        // A list sized by its rows measures them once without a width before laying them out at
        // its own, and pulls the scroll back to where those heights end. An open row wraps by
        // width, so without a width it measures short and the list cannot reach its bottom.
        // Rows get the list's width from the frame before; the first frame has none yet.
        let width = self.row_width;
        v_flex()
            .when(width > px(0.), |el| el.w(width))
            .when(width <= px(0.), |el| el.w_full())
            .when(ix == 0 && !spaced, |el| el.pt_4())
            .child(self.row_content(ix, window, cx))
            .into_any_element()
    }

    fn row_content(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (Some(outline), Some(row)) = (self.outline.clone(), self.rows.get(ix)) else { return div().into_any_element() };
        let theme = cx.theme().clone();
        let theme = &theme;
        match *row {
            Row::Heading(s, l) => {
                let section = &outline.sections[s];
                let (name, icon, color, count) = match l {
                    None => {
                        let (icon, color) = style(&section.key, None);
                        (title(&section.key), icon, color, None)
                    }
                    Some(l) => {
                        let (name, icon, color) = part_style(&outline, Part::List(s, l));
                        (name, icon, color, Some(part_count(&outline, Part::List(s, l))))
                    }
                };
                heading(icon, color, name, count, ix == 0, theme)
            }
            Row::Facts(s) => {
                let facts = outline.sections[s]
                    .fields
                    .iter()
                    .map(|f| {
                        let label = div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).truncate().child(f.key.clone());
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
                self.item(&items[i], location(&outline, s, l, i), ix, edge, &outline, theme, window, cx)
            }
            Row::Rule(s, l, i, edge) => {
                let Entries::Rules(rules) = &outline.sections[s].lists[l].entries else { unreachable!() };
                self.rule(&rules[i], location(&outline, s, l, i), ix, edge, &outline, theme, window, cx)
            }
            Row::End => div().h(px(16.)).into_any_element(),
        }
    }

    fn item(&self, item: &Item, at: Location, ix: usize, edge: Edge, outline: &Outline, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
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
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(label.clone()))
                    .when(!values.is_empty(), |el| el.child(div().text_xs().text_color(theme.muted_foreground).truncate().child(values.join("  ·  ")))),
            )
            .children(refs.map(|refs| div().flex_shrink_0().child(refs)));
        self.row(label.into(), line, &item.fields, at, ix, edge, outline, theme, window, cx)
    }

    fn rule(&self, rule: &Rule, at: Location, ix: usize, edge: Edge, outline: &Outline, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let matches: Vec<AnyElement> = if rule.matches.is_empty() {
            vec![div().text_xs().text_color(theme.muted_foreground).child("任意").into_any_element()]
        } else {
            rule.matches
                .iter()
                .map(|f| {
                    h_flex()
                        .flex_shrink_0()
                        .max_w(px(320. + 2. * FOCUS_RING_ROOM))
                        .gap_1p5()
                        .ring_room()
                        .overflow_hidden()
                        .text_xs()
                        .child(key_label(f.key.clone(), theme))
                        .child(div().min_w_0().ring_room().truncate().child(self.value(f, 2, outline, theme, cx)))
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
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground.opacity(0.7))
                    .child((at.index + 1).to_string()),
            )
            .child(h_flex().flex_1().min_w_0().gap_4().ring_room().overflow_hidden().children(matches))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .text_xs()
                    .child(div().text_color(action).font_family(theme.mono_font_family.clone()).font_weight(FontWeight::MEDIUM).child(rule.action.clone()))
                    .when(!targets.is_empty(), |el| el.child(div().text_color(theme.muted_foreground.opacity(0.6)).child("→")))
                    .children(targets),
            );
        self.row(SharedString::from(format!("规则 {}", at.index + 1)), line, &rule.fields, at, ix, edge, outline, theme, window, cx)
    }

    /// A row of a rounded group, opening to every field it sets.
    #[allow(clippy::too_many_arguments)]
    fn row(&self, name: SharedString, line: Div, fields: &[Field], at: Location, ix: usize, edge: Edge, outline: &Outline, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Nothing set beyond its type and tag: nothing to open.
        let openable = !fields.is_empty();
        let open = openable && self.open.contains(&at);
        let id = SharedString::from(format!("{}.{}.{}.{}", self.profile.unwrap_or(DEFAULT_ID), at.section, at.list, at.index));
        let progress = spring((id.clone(), "expand"), if open { 1_f32 } else { 0. }, fold_motion(), window, cx).clamp(0., 1.);
        let expanded = progress > 0.001 || open;
        let flash = self.flash.as_ref().filter(|(l, _)| *l == at).map(|(_, n)| *n);
        let toggle = at.clone();
        let background = super::widgets::node_background(theme);
        let radius = px(super::widgets::TILE_RADIUS);
        let line = line
            .id(id.clone())
            .role(if openable { Role::Button } else { Role::ListItem })
            .aria_label(name)
            .when(openable, |el| el.aria_expanded(open))
            .px_3()
            .py_2p5()
            .min_h(px(40.))
            .when(edge.first, |el| el.rounded_t(radius))
            .when(edge.last && !expanded, |el| el.rounded_b(radius))
            .when(openable, |el| {
                el.pressable_row(theme)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.expand(toggle.clone(), ix, cx)))
            })
            .child(
                Icon::new(AppIcon::CaretRight)
                    .size(px(12.5))
                    .rotate(radians(std::f32::consts::FRAC_PI_2 * progress))
                    .text_color(theme.muted_foreground.opacity(0.6))
                    // Kept for the column's width, so the rows' right edges line up.
                    .when(!openable, |el| el.invisible()),
            );
        let sky = sky_color();
        let edge_border = super::widgets::recessed_border(theme);
        v_flex()
            .relative()
            .mx_4()
            .bg(background)
            .border_l_1()
            .border_r_1()
            .border_color(edge_border)
            .when(edge.first, |el| el.rounded_t(radius).border_t_1())
            .when(edge.last, |el| el.rounded_b(radius).border_b_1())
            .when(!edge.first, |el| {
                el.child(div().absolute().top_0().left(px(TEXT_INSET)).right_0().h(px(1.)).bg(super::widgets::hairline(theme)))
            })
            .child(line)
            .when(expanded, |el| {
                el.child(MotionReveal::new((ElementId::from(id.clone()), "fields"), progress,
                    h_flex()
                        .flex_wrap()
                        .items_start()
                        .mx_3()
                        .mb_3()
                        .px_3()
                        .py_2p5()
                        .rounded(radius)
                        .bg(theme.background)
                        .children(fields.iter().map(|f| {
                            v_flex()
                                .w(relative(0.5))
                                .min_w(px(240.))
                                .py_1p5()
                                .pr_4()
                                .gap_0p5()
                                .child(div().text_xs().font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(f.key.clone()))
                                .child(div().text_xs().whitespace_normal().child(self.value(f, usize::MAX, outline, theme, cx)))
                        }))
                        .opacity(progress)
                        .into_any_element(),
                ))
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
                .rounded(px(super::widgets::CHIP_RADIUS))
                .bg(super::widgets::word_fill(color))
                .text_color(super::widgets::tint_ink(color, theme))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(tag.clone());
            match target {
                Some(target) => chip
                    .role(Role::Link)
                    .aria_label(tag.clone())
                    .pressable(theme)
                    .cursor_pointer()
                    .hover(|s| s.bg(super::widgets::word_fill_hover(color)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.jump(target.clone(), cx);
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
/// `first`: at the top of the page, as far below what is above it as any first row.
fn heading(icon: Icon, color: Hsla, name: SharedString, count: Option<usize>, first: bool, theme: &Theme) -> AnyElement {
    h_flex()
        .px_4()
        .when(first, |el| el.pt_4())
        .when(!first, |el| el.pt_5())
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
        .rounded(px(super::widgets::TILE_RADIUS))
        .bg(super::widgets::node_background(theme))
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
                .when(i > 0, |el| el.border_l_1().border_color(super::widgets::hairline(theme)))
                .child(label)
                .child(
                    h_flex()
                        .min_h(px(22. + 2. * FOCUS_RING_ROOM))
                        .items_center()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .min_w_0()
                        .ring_room()
                        .truncate()
                        .child(value),
                )
        }))
        .into_any_element()
}

/// A field name on grey, before its value.
fn key_label(key: String, theme: &Theme) -> Div {
    div().flex_shrink_0().px_1().rounded_sm().bg(theme.foreground.opacity(0.06)).font_family(theme.mono_font_family.clone()).text_color(theme.muted_foreground).child(key)
}

/// A kind to filter by: its dot, its name, how many; the selected one tinted.
fn chip(id: impl Into<gpui_kit::ElementId>, color: Option<Hsla>, name: SharedString, count: usize, selected: bool, theme: &Theme) -> gpui_kit::Stateful<Div> {
    let sky = sky_color();
    h_flex()
        .id(id)
        .role(Role::RadioButton)
        .aria_label(name.clone())
        .aria_toggled(if selected { Toggled::True } else { Toggled::False })
        .flex_shrink_0()
        .h(px(24.))
        .px_2p5()
        .gap_1p5()
        .rounded_full()
        .text_xs()
        .pressable(theme)
        .cursor_pointer()
        .when(selected, |el| el.bg(super::widgets::word_fill(sky)).text_color(super::widgets::tint_ink(sky, theme)).font_weight(FontWeight::MEDIUM))
        .when(!selected, |el| {
            let fill = super::widgets::node_background(theme);
            el.bg(fill).text_color(theme.foreground.opacity(0.75)).hover(move |s| s.bg(fill.blend(super::widgets::control_hover(theme))))
        })
        .children(color.map(|c| dot(c).size(px(6.))))
        .child(name)
        .child(div().font_features(tabular()).text_color(if selected { sky } else { theme.muted_foreground }).child(count.to_string()))
}

/// What kept a profile from being shown: content that does not parse, or a file that could not be
/// read.
pub(super) fn unreadable(error: &app_state::Error) -> &'static str {
    if *error.kind() == app_state::ErrorKind::InvalidProfile { "无法解析" } else { "无法读取" }
}

/// What went wrong, under the strip.
pub(super) fn problem(label: &'static str, error: &app_state::Error, theme: &Theme) -> AnyElement {
    super::widgets::failure(label, error, theme).mx_4().mb_3().into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(names: &[&str]) -> Vec<(String, usize)> {
        names.iter().map(|k| ((*k).to_owned(), 1)).collect()
    }

    #[test]
    fn another_profile_clears_the_kind() {
        assert_eq!(kept_kind(Some("vless".into()), false, &kinds(&["vless", "trojan"])), None);
    }

    #[test]
    fn a_kind_gone_from_the_list_is_cleared() {
        assert_eq!(kept_kind(Some("vless".into()), true, &kinds(&["trojan", "direct"])), None);
        // One kind left: the filter bar is gone, so is the filter.
        assert_eq!(kept_kind(Some("vless".into()), true, &kinds(&["vless"])), None);
        assert_eq!(kept_kind(Some("vless".into()), true, &[]), None);
    }

    #[test]
    fn a_kind_still_offered_is_kept() {
        assert_eq!(kept_kind(Some("vless".into()), true, &kinds(&["trojan", "vless"])), Some("vless".into()));
        assert_eq!(kept_kind(None, true, &kinds(&["trojan", "vless"])), None);
    }
}
