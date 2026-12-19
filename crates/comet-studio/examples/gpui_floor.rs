//! Empty GPUI window used as the memory floor for comet-studio.
//! cargo run --release -p comet-studio --example gpui_floor
//! COMET_FLOOR=yahei|fonts|ui  selects a heavier floor.

use gpui::{div, prelude::*, px, size, App, Bounds, WindowBounds, WindowOptions};
use gpui_platform::application;

fn main() {
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1460.), px(900.)), cx);
        let mut options = WindowOptions::default().window_bounds(WindowBounds::Windowed(bounds));
        if std::env::var("COMET_FLOOR").ok().as_deref() == Some("chrome") {
            options.titlebar = Some(gpui::TitlebarOptions {
                title: Some("floor".into()),
                appears_transparent: true,
                traffic_light_position: None,
            });
        }
        cx.open_window(options, |_window, cx| cx.new(|_| Floor))
        .unwrap();
        cx.activate(true);
    });
}

struct Floor;

impl Render for Floor {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let mode = std::env::var("COMET_FLOOR").unwrap_or_default();
        let mut root = div().size_full();
        match mode.as_str() {
            "yahei" => {
                root = root.font_family("Microsoft YaHei").child("串口工作台 设备 连接设置");
            }
            "fonts" => {
                root = root
                    .font_family("Microsoft YaHei")
                    .child("串口工作台 设备 连接设置")
                    .child(div().font_family("Cascadia Code").child("RX TX SYS 0123456789"))
                    .child(div().font_family("Segoe MDL2 Assets").child("\u{E713}"))
                    .child(div().font_family("JetBrains Mono").child("mono"))
                    .child(div().font_family("Consolas").child("consolas"))
                    .child(div().font_family("Source Code Pro").child("source"))
                    .child(div().font_family("Fira Code").child("fira"));
            }
            "path" => {
                root = root.child(
                    gpui::canvas(
                        |_, _, _| {},
                        |bounds, _, window, _| {
                            let mut path = gpui::PathBuilder::stroke(px(1.5));
                            path.move_to(bounds.origin);
                            path.line_to(bounds.origin + gpui::point(px(16.), px(16.)));
                            if let Ok(path) = path.build() {
                                window.paint_path(path, gpui::rgb(0xffffff));
                            }
                        },
                    )
                    .size(px(16.)),
                );
            }
            "ui" => {
                root = root.font_family("Microsoft YaHei").text_size(px(13.));
                for index in 0..80 {
                    root = root.child(
                        div()
                            .px(px(8.))
                            .child(format!("设备 {index} COM{index} 115200 日志行 RX payload")),
                    );
                }
            }
            _ => {}
        }
        root
    }
}
