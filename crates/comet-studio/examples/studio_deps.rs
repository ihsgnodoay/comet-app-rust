//! Empty window linked against the same crates as comet-studio.
//! cargo run --release -p comet-studio --example studio_deps

use gpui::{div, prelude::*, px, size, App, Bounds, WindowBounds, WindowOptions};
use gpui_platform::application;

fn main() {
    let _ = comet_core::SessionStore::new();
    let _ = comet_serial::serial_ports();
    application().run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1460.), px(900.)), cx);
        cx.open_window(
            WindowOptions::default()
                .window_bounds(WindowBounds::Windowed(bounds))
                .window_min_size(size(px(900.), px(600.)))
                .titlebar(Some(
                    gpui::TitlebarOptions::default()
                        .title(gpui::SharedString::from("deps"))
                        .appears_transparent(true),
                )),
            |_window, cx| cx.new(|_| DepsFloor),
        )
        .unwrap();
        cx.activate(true);
    });
}

struct DepsFloor;

impl Render for DepsFloor {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}
