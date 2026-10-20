#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui::{
    Role, App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_platform::application;

struct Hello {
    clicks: u32,
}

impl Render for Hello {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("root")
            .role(Role::Application)
            .aria_label("gpui-hello")
            .size_full()
            .flex()
            .flex_col()
            .gap_4()
            .justify_center()
            .items_center()
            .bg(rgb(0x1e1e2e))
            .text_xl()
            .text_color(rgb(0xffffff))
            .child(format!("Hello from GPUI ({})", std::env::consts::OS))
            .child(
                div()
                    .id("click-me")
                    .role(Role::Button)
                    .aria_label(format!("Clicked {} times", self.clicks))
                    .px_4()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(0x3b82f6))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(0x2563eb)))
                    .child(format!("Clicked {} times", self.clicks))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.clicks += 1;
                        cx.notify();
                    })),
            )
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    log::info!("starting");
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(480.), px(320.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Hello { clicks: 0 }),
        )
        .unwrap();
        cx.activate(true);
    });
}
