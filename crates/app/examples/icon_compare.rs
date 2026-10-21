//! The numbered icons of `docs/design/icons.md` as GPUI renders them, the Lucide icon in use now
//! beside the hand-drawn A and B, on the app's grey and on a white card.
//!
//!   cargo run -p app --example icon_compare
//!
//! It reads `.cache/icon-compare/`: `custom` links to `crates/app/assets/icons` (candidates sit
//! there while they are judged) and `lucide-all` to the icons of the `gpui-kit-assets` crate in
//! the cargo registry.

use std::borrow::Cow;
use std::path::PathBuf;

use gpui_kit::{
    App, AppContext, AssetSource, Bounds, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, WindowBounds, WindowOptions, div, px, rgb, size, svg,
};

/// Number, file name, label, the Lucide icon in use now.
const ICONS: [(&str, &str, &str, &str); 46] = [
    ("01", "download", "下载速率", "arrow-down"),
    ("02", "upload", "上传速率", "arrow-up"),
    ("03", "memory", "核心内存", "cpu"),
    ("04", "traffic", "本次流量", "chart-pie"),
    ("05", "latency-test", "测速", "zap"),
    ("06", "inbound", "代理入站", "ethernet-port"),
    ("07", "system-proxy", "系统代理", "globe"),
    ("08", "authorize", "一次授权", "settings"),
    ("09", "start", "启动", "play"),
    ("10", "stop", "停止", "square"),
    ("11", "pause", "暂停", "pause"),
    ("12", "install", "安装 Helper", "download"),
    ("13", "sort", "排序", "arrow-down-wide-narrow"),
    ("14", "filter", "级别筛选", "list-filter"),
    ("15", "wrap", "自动换行", "text-wrap"),
    ("16", "export", "导出", "file-down"),
    ("17", "import", "导入", "file-down"),
    ("18", "clear", "清空日志", "trash"),
    ("19", "jump-latest", "回到最新", "arrow-down"),
    ("20", "local-profile", "本地配置", "file-text"),
    ("21", "remote-profile", "远程配置", "cloud"),
    ("22", "edit", "编辑", "pencil"),
    ("23", "content", "配置内容", "braces"),
    ("24", "more", "更多", "ellipsis"),
    ("25", "new", "新建", "plus"),
    ("26", "update", "更新", "refresh-cw"),
    ("27", "duplicate", "复制为新配置", "copy-plus"),
    ("28", "copy-link", "复制订阅链接", "link"),
    ("29", "reveal", "在 Finder 中显示", "folder-open"),
    ("30", "choose-file", "选择文件", "folder-open"),
    ("31", "delete", "删除", "trash"),
    ("32", "move-up", "上移", "arrow-up"),
    ("33", "move-down", "下移", "arrow-down"),
    ("34", "copy", "复制", "copy"),
    ("35", "success", "成功", "circle-check"),
    ("36", "error", "错误", "circle-x"),
    ("37", "warning", "警告", "triangle-alert"),
    ("38", "note", "说明", "info"),
    ("39", "check", "当前项", "check"),
    ("40", "close", "关闭", "x"),
    ("41", "chevron-down", "下拉箭头", "chevron-down"),
    ("42", "chevron-right", "子菜单", "chevron-right"),
    ("43", "expand-all", "全部展开", "chevrons-up-down"),
    ("44", "collapse-all", "全部折叠", "chevrons-down-up"),
    ("45", "select", "选择器", "chevrons-up-down"),
    ("46", "loader", "加载中", "loader-circle"),
];

struct Icons(PathBuf);

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(rest) = path.strip_prefix("cmp/") {
            return Ok(std::fs::read(self.0.join(rest)).ok().map(Cow::Owned));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

const INK: u32 = 0x171717;
const MUTED: u32 = 0x737373;

fn icon(file: &str, size: f32, color: u32) -> impl IntoElement {
    svg().path(SharedString::from(format!("cmp/{file}"))).size(px(size)).flex_shrink_0().text_color(rgb(color))
}

/// One variant: 14 and 16 on the sidebar grey, 12 and 16 on white.
fn variant(title: &str, file: Option<String>) -> impl IntoElement {
    let column = div().w(px(64.)).flex().flex_col().items_center().gap_1().child(div().text_xs().text_color(rgb(MUTED)).child(title.to_owned()));
    match file {
        None => column.child(div().h(px(56.)).flex().items_center().text_xs().text_color(rgb(0xb0b0b0)).child("—")),
        Some(file) => column
            .child(div().w_full().h(px(28.)).rounded_md().bg(rgb(0xebebeb)).flex().items_center().justify_center().gap_2()
                .child(icon(&file, 14., MUTED)).child(icon(&file, 16., MUTED)))
            .child(div().w_full().h(px(28.)).rounded_md().bg(rgb(0xffffff)).flex().items_center().justify_center().gap_2()
                .child(icon(&file, 12., INK)).child(icon(&file, 16., INK))),
    }
}

struct Sheet {
    dir: PathBuf,
}

impl Render for Sheet {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let cells = ICONS.iter().map(|&(number, name, label, lucide)| {
            let b = self.dir.join(format!("custom/{name}-b.svg")).exists().then(|| format!("custom/{name}-b.svg"));
            div()
                .w(px(232.))
                .p_2()
                .rounded_lg()
                .bg(rgb(0xfafafa))
                .border_1()
                .border_color(rgb(0xe5e5e5))
                .flex()
                .flex_col()
                .gap_1p5()
                .child(div().flex().gap_1p5().text_sm()
                    .child(div().font_weight(FontWeight::BOLD).text_color(rgb(INK)).child(number))
                    .child(div().text_color(rgb(INK)).child(label))
                    .child(div().text_xs().text_color(rgb(MUTED)).child(name)))
                .child(div().flex().gap_1()
                    .child(variant("现在", Some(format!("lucide-all/{lucide}.svg"))))
                    .child(variant("A", Some(format!("custom/{name}.svg"))))
                    .child(variant("B", b)))
        });
        div()
            .id("sheet")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .bg(rgb(0xf5f5f5))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_lg().font_weight(FontWeight::BOLD).text_color(rgb(INK)).child("图标 01–46：现在 / A / B（GPUI 实际渲染）"))
            .child(div().text_xs().text_color(rgb(MUTED)).child("每格：灰底 14pt + 16pt（侧栏底色），白底 12pt + 16pt"))
            .child(div().flex().flex_wrap().gap_2().children(cells))
    }
}

fn main() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.cache/icon-compare");
    gpui_kit::application().with_assets(Icons(dir.clone())).run(move |cx: &mut App| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(1040.), px(900.)), cx);
        let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() };
        gpui_kit::open_window(options, cx, |_, cx| cx.new(|_| Sheet { dir })).expect("open window");
        cx.activate(true);
    });
}
