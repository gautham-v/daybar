//! Dev preview: renders the popover in a normal window against `StubSource`.
//!
//! `cargo run --example popover_preview`, or with `DAYBAR_PREVIEW_MENU=1` to
//! start with the "···" menu open. `DAYBAR_PREVIEW_DATE`, `DAYBAR_PREVIEW_EXPAND`
//! and `DAYBAR_NOTES_FOLDER` pick the day, an expanded row and a notes folder.

use chrono::{Local, NaiveDate, NaiveDateTime};
use daybar::calendar::{stub::StubSource, CalendarSource};
use daybar::ui::icons::Assets;
use daybar::ui::popover::{self, Popover, PopoverEvent};
use gpui::{
    div, point, px, size, App, AppContext, Application, Bounds, Focusable, IntoElement,
    ParentElement, Render, Styled, TitlebarOptions, Window, WindowBounds, WindowOptions,
};

/// A frame around the popover so its rounded corners and shadowless edge are
/// visible against something that is not the popover's own background.
struct Preview {
    popover: gpui::Entity<Popover>,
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
            .child(self.popover.clone())
    }
}

fn main() {
    Application::new().with_assets(Assets).run(|cx: &mut App| {
        popover::bind_keys(cx);

        let bounds = Bounds {
            origin: point(px(120.), px(120.)),
            size: size(px(368.), px(760.)),
        };

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("daybar preview".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| {
                let popover = cx.new(|cx| {
                    let source = StubSource::new();
                    let provider = Box::new(move |d: NaiveDate| source.events_between(d, d));
                    // Pin "now" to mid-afternoon so past/next-up styling shows.
                    // DAYBAR_PREVIEW_DATE=2026-12-21 previews another day.
                    let date = std::env::var("DAYBAR_PREVIEW_DATE")
                        .ok()
                        .and_then(|d| NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok())
                        .unwrap_or_else(|| Local::now().date_naive());
                    let now: Box<dyn Fn() -> NaiveDateTime> =
                        Box::new(move || date.and_hms_opt(12, 40, 0).expect("valid time"));
                    // DAYBAR_NOTES_FOLDER=<folder> shows the Prep and Notes
                    // buttons. The folder is read in the background; give the
                    // first read a moment so an expanded row has its button.
                    let notes = daybar::notes::Library::new(daybar::prefs::notes_folder());
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    let mut popover =
                        Popover::new(provider, now, cx).with_notes(notes, "Alex Rivera".into());
                    // DAYBAR_PREVIEW_EXPAND=1 opens with that row (from 0) expanded.
                    if let Some(index) = std::env::var("DAYBAR_PREVIEW_EXPAND")
                        .ok()
                        .and_then(|i| i.parse::<usize>().ok())
                    {
                        if let Some(event) = popover.events_on(date).get(index) {
                            popover.toggle_row(index, &event.id.clone(), cx);
                        }
                    }
                    // DAYBAR_PREVIEW_MENU=1 opens with the "···" menu showing.
                    if std::env::var_os("DAYBAR_PREVIEW_MENU").is_some() {
                        popover.show_menu(cx);
                    }
                    popover
                });

                cx.subscribe(&popover, |_, event, _| match event {
                    PopoverEvent::Close => println!("preview: popover asked to close"),
                    PopoverEvent::Refresh => println!("preview: refresh requested"),
                    PopoverEvent::ItemsChanged => println!("preview: menu bar items switched"),
                })
                .detach();

                window.focus(&popover.focus_handle(cx));
                cx.new(|_| Preview { popover })
            },
        )
        .expect("open preview window");

        cx.activate(true);
    });
}
