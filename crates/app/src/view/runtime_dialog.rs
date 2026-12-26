use std::cell::Cell;
use std::rc::Rc;

use app_state::Error;
use gpui_kit::component::diff::{Diff, DiffChangeIndicator, DiffFile, DiffHunkSeparator, DiffState};
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::{App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Pixels, Render, SharedString, Styled, Task, Window, div, px};

use super::press::PressButton;
use super::widgets::{DIALOG_CHROME, TILE_RADIUS, action_button, centered_top, flag_text, frame_border, measure, quiet_button};
use crate::assets::AppIcon;
use crate::model::Model;

const FOOTER: f32 = 12. + 29.;

pub fn runtime_config_button(id: &'static str, model: &Entity<Model>, cx: &App) -> PressButton {
    let model = model.clone();
    quiet_button(id, cx)
        .accessibility_label("运行配置")
        .icon(Icon::new(AppIcon::Eye))
        .tooltip("运行配置")
        .on_click(move |_, window, cx| open_runtime_config(model.clone(), window, cx))
}

fn open_runtime_config(model: Entity<Model>, window: &mut Window, cx: &mut App) {
    let viewport = window.viewport_size();
    let width = (viewport.width - px(120.)).min(px(980.));
    let height = (viewport.height - px(260.)).max(px(240.));
    let view = cx.new(|cx| RuntimeConfig::new(model, height, cx));
    window.open_dialog(cx, move |dialog, window, cx| {
        let top = centered_top(window, view.read(cx).measured.get() + DIALOG_CHROME);
        dialog.title("运行配置").w(width).margin_top(top).entrance(DialogEntrance::FadeSlide).child(view.clone())
    });
}

enum Body {
    Loading,
    Ready { diff: Entity<DiffState>, facts: SharedString },
    Failed,
}

struct RuntimeConfig {
    body: Body,
    height: Pixels,
    measured: Rc<Cell<f32>>,
    _fetch: Task<()>,
}

impl RuntimeConfig {
    fn new(model: Entity<Model>, height: Pixels, cx: &mut Context<Self>) -> Self {
        let fetch = model.read(cx).running_config_patch();
        let task = cx.spawn(async move |this, cx| {
            let loaded = match fetch.await {
                Ok(running) => {
                    let parse = async move {
                        let files = DiffFile::parse(&running.patch).map_err(|e| Error::other(e.message().to_string()))?;
                        Ok((running.profile_id, files))
                    };
                    cx.background_executor().spawn(parse).await
                }
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                this.body = match loaded {
                    Ok((id, files)) => {
                        let name = id.parse().ok().and_then(|id| model.read(cx).profile(id)).map(|p| p.name.clone());
                        let (added, removed) = files.iter().fold((0, 0), |(a, r), f| (a + f.additions(), r + f.deletions()));
                        let facts = [format!("新增 {added} 行"), format!("删除 {removed} 行")].into_iter().chain(name).collect::<Vec<_>>().join(" · ");
                        Body::Ready { diff: cx.new(|cx| DiffState::new(files, cx)), facts: facts.into() }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "reading the running config failed");
                        Body::Failed
                    }
                };
                cx.notify();
            })
            .ok();
        });
        Self { body: Body::Loading, height, measured: Rc::new(Cell::new(f32::from(height) + FOOTER)), _fetch: task }
    }
}

impl Render for RuntimeConfig {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let frame = div().h(self.height).rounded(px(TILE_RADIUS)).border_1().border_color(frame_border(&theme)).overflow_hidden();
        let (content, facts) = match &self.body {
            Body::Loading => (
                frame.flex().items_center().justify_center().child(Spinner::new().color(theme.muted_foreground).with_size(px(16.))),
                None,
            ),
            Body::Ready { diff, facts } => (
                frame.child(Diff::new(diff)
                    .size_full()
                    .header_visible(false)
                    .line_number(true)
                    .change_indicator(DiffChangeIndicator::Bars)
                    .hunk_separator(DiffHunkSeparator::LineInfo)),
                Some(facts.clone()),
            ),
            Body::Failed => (
                frame.flex().items_center().justify_center().text_sm().text_color(theme.muted_foreground).child("无法读取运行配置"),
                None,
            ),
        };
        let close = action_button("runtime-config-close", cx).label("关闭").on_click(|_, window, cx| window.close_dialog(cx));
        v_flex()
            .relative()
            .gap_3()
            .child(measure(self.measured.clone()))
            .child(content)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().text_xs().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).truncate().children(facts.map(|facts| flag_text(&facts))))
                    .child(close),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_component_reads_every_line_of_the_patch() {
        let profile = r#"{"log": {"output": "box.log"}, "outbounds": [{"type": "direct"}]}"#;
        let runtime = r#"{"inbounds": [{"type": "mixed", "listen_port": 7890}], "outbounds": [{"type": "direct"}]}"#;
        let patch = app_state::runtime_config::patch(profile, runtime).unwrap();
        let files = DiffFile::parse(&patch).unwrap();
        let count = |sign: char| patch.lines().filter(|l| l.starts_with(sign) && !l.starts_with("+++") && !l.starts_with("---")).count();
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].additions(), files[0].deletions()), (count('+'), count('-')));
        assert!(files[0].additions() > 0 && files[0].deletions() > 0, "{patch}");
    }
}
