//! Dev preview: renders the world clocks panel in a normal window over the
//! stub cities and battery levels.
//!
//! `cargo run --example clocks_preview`

use chrono::{DateTime, TimeZone, Utc};
use daybar::battery;
use daybar::clocks::Cities;
use daybar::ui::clocks_popover::{ClocksEvent, ClocksPopover};
use daybar::ui::icons::Assets;
use gpui::{
    div, point, px, size, App, AppContext, Application, Bounds, Focusable, IntoElement,
    ParentElement, Render, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions,
};

/// A frame around the panel so its rounded corners are visible against
/// something that is not the panel's own background.
struct Preview {
    clocks: gpui::Entity<ClocksPopover>,
}

impl Render for Preview {
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .bg(gpui::rgb(0xd7d3cc))
            .p(px(24.))
            .child(self.clocks.clone())
    }
}

fn main() {
    Application::new().with_assets(Assets).run(|cx: &mut App| {
        let bounds = Bounds {
            origin: point(px(120.), px(120.)),
            size: size(px(428.), px(520.)),
        };

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("daybar clocks preview".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let clocks = cx.new(|cx| {
                    // Pin "now" to 5:08 PM in Seattle on a December Saturday,
                    // when Perth is at work and Europe is asleep.
                    let now: Box<dyn Fn() -> DateTime<Utc>> =
                        Box::new(|| Utc.with_ymd_and_hms(2026, 12, 13, 1, 8, 0).unwrap());
                    let mut clocks = ClocksPopover::new(
                        Cities::stub(),
                        now,
                        Box::new(|cities| {
                            println!("preview: would save {} cities", cities.others.len())
                        }),
                        cx,
                    );
                    clocks.set_devices(battery::stub(), cx);
                    clocks
                });

                cx.subscribe(&clocks, |_, event, _| match event {
                    ClocksEvent::Close => println!("preview: panel asked to close"),
                })
                .detach();

                window.focus(&clocks.focus_handle(cx));
                cx.new(|_| Preview { clocks })
            },
        )
        .expect("open preview window");

        cx.activate(true);
    });
}
