//! The world clocks panel: one row per city with its day bar and the time
//! there, a slider that moves the time shown, a field for adding cities, and
//! a line of battery levels at the bottom.
//!
//! Owns the city list, the scrubbed time, and what has been typed into the
//! add field. The maths lives in [`crate::clocks`]; this file only lays it
//! out and turns clicks, drags and keys into changes.
//!
//! The add field is not a text input: the panel has one focus, and printable
//! keys go into the query. That is enough for a city name and avoids a second
//! focus target inside a popover that closes when it loses focus.

use std::cell::Cell;
use std::rc::Rc;

use chrono::{DateTime, Utc};
use gpui::prelude::FluentBuilder;
use gpui::{
    canvas, div, px, size, AnyWindowHandle, App, Bounds, Context, EventEmitter, FocusHandle,
    Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Render, SharedString, Size,
    StatefulInteractiveElement, Styled, Window,
};

use crate::battery::Device;
use crate::clocks::{self, Cities, City, CityTime, Phase};
use crate::ui::theme::{self, Theme};
use crate::ui::PopoverView;

/// Events the panel raises to whoever owns its window.
pub enum ClocksEvent {
    /// Esc with nothing left to undo: close the window.
    Close,
}

/// Clock, injectable so the preview and tests can pin "now".
pub type UtcClock = Box<dyn Fn() -> DateTime<Utc>>;

/// Called with the list whenever a city is added or removed.
pub type SaveCities = Box<dyn Fn(&Cities)>;

/// Key context, so the calendar popover's bindings do not apply here.
pub const KEY_CONTEXT: &str = "DaybarClocks";

/// How many suggestions the add field offers at once.
const MAX_SUGGESTIONS: usize = 5;
/// Longest query the add field takes; no city name comes close.
const MAX_QUERY: usize = 40;

pub struct ClocksPopover {
    focus: FocusHandle,
    cities: Cities,
    /// Home's minute of the day the panel is showing, when it is not "now".
    scrub: Option<u32>,
    /// Whether a drag on a day bar or the slider is in progress.
    dragging: bool,
    /// What has been typed into the add field.
    query: String,
    /// Which suggestion Enter will add.
    highlighted: usize,
    devices: Vec<Device>,
    theme: Theme,
    /// See `Popover::appearance`: one view outlives many windows.
    appearance: Option<(AnyWindowHandle, gpui::Subscription)>,
    now: UtcClock,
    save: SaveCities,
    /// Where the day bars sit in the window, recorded each frame, so a drag
    /// can be turned into a time without assuming where the panel is drawn.
    track: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl ClocksPopover {
    pub fn new(cities: Cities, now: UtcClock, save: SaveCities, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            cities,
            scrub: None,
            dragging: false,
            query: String::new(),
            highlighted: 0,
            devices: Vec::new(),
            theme: Theme::default(),
            appearance: None,
            now,
            save,
            track: Rc::new(Cell::new(None)),
        }
    }

    /// Convenience for the common case: system clock.
    pub fn with_system_clock(cities: Cities, save: SaveCities, cx: &mut Context<Self>) -> Self {
        Self::new(cities, Box::new(Utc::now), save, cx)
    }

    /// Replace the battery levels shown at the bottom.
    pub fn set_devices(&mut self, devices: Vec<Device>, cx: &mut Context<Self>) {
        if self.devices != devices {
            self.devices = devices;
            cx.notify();
        }
    }

    /// Back to now with an empty add field: what a fresh open should show.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.scrub = None;
        self.dragging = false;
        self.query.clear();
        self.highlighted = 0;
        cx.notify();
    }

    pub fn cities(&self) -> &Cities {
        &self.cities
    }

    /// The minute of home's day being shown, when the slider has been moved.
    pub fn scrub(&self) -> Option<u32> {
        self.scrub
    }

    /// The instant the rows describe: now, or the scrubbed time.
    fn shown_at(&self) -> DateTime<Utc> {
        let now = (self.now)();
        match self.scrub {
            Some(minute) => clocks::scrubbed(&self.cities, now, minute),
            None => now,
        }
    }

    fn suggestions(&self) -> Vec<&'static City> {
        clocks::suggest(&self.query, &self.cities.names(), MAX_SUGGESTIONS)
    }

    // ── Changes ──────────────────────────────────────────────────────────────

    fn add(&mut self, city: &City, cx: &mut Context<Self>) {
        self.cities.add(city.clone());
        (self.save)(&self.cities);
        self.query.clear();
        self.highlighted = 0;
        cx.notify();
    }

    fn remove(&mut self, name: &str, cx: &mut Context<Self>) {
        self.cities.remove(name);
        (self.save)(&self.cities);
        cx.notify();
    }

    fn back_to_now(&mut self, cx: &mut Context<Self>) {
        self.scrub = None;
        cx.notify();
    }

    /// Move the shown time to wherever `position` falls along the day bars.
    fn scrub_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(track) = self.track.get() else {
            return;
        };
        let width: f32 = track.size.width.into();
        if width <= 0.0 {
            return;
        }
        let x: f32 = (position.x - track.origin.x).into();
        let minute = clocks::minute_at_fraction(x / width);
        if self.scrub != Some(minute) {
            self.scrub = Some(minute);
            cx.notify();
        }
    }

    fn begin_drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.dragging = true;
        self.scrub_to(position, cx);
    }

    /// ← and →: a step earlier or later, starting from now's nearest step.
    fn nudge(&mut self, steps: i32, cx: &mut Context<Self>) {
        let live = clocks::home_minute(&self.cities, (self.now)());
        let base = self
            .scrub
            .unwrap_or(live / clocks::SCRUB_STEP * clocks::SCRUB_STEP) as i32;
        let next = base + steps * clocks::SCRUB_STEP as i32;
        self.scrub = Some(next.clamp(0, clocks::DAY_MINUTES as i32) as u32);
        cx.notify();
    }

    /// Esc: clear the add field first, then go back to now, then close.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !self.query.is_empty() {
            self.query.clear();
            self.highlighted = 0;
            cx.notify();
        } else if self.scrub.is_some() {
            self.back_to_now(cx);
        } else {
            cx.emit(ClocksEvent::Close);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.platform || keystroke.modifiers.control {
            return;
        }
        let typing = !self.query.is_empty();
        match keystroke.key.as_str() {
            "escape" => self.dismiss(cx),
            "enter" => {
                if let Some(city) = self.suggestions().get(self.highlighted).copied() {
                    self.add(city, cx);
                }
            }
            "backspace" => {
                if self.query.pop().is_some() {
                    self.highlighted = 0;
                    cx.notify();
                }
            }
            "down" if typing => {
                let count = self.suggestions().len();
                if count > 0 {
                    self.highlighted = (self.highlighted + 1) % count;
                    cx.notify();
                }
            }
            "up" if typing => {
                let count = self.suggestions().len();
                if count > 0 {
                    self.highlighted = (self.highlighted + count - 1) % count;
                    cx.notify();
                }
            }
            "left" if !typing => self.nudge(-1, cx),
            "right" if !typing => self.nudge(1, cx),
            _ => {
                let Some(typed) = keystroke.key_char.as_deref() else {
                    return;
                };
                if typed.chars().any(char::is_control) || (!typing && typed.trim().is_empty()) {
                    return;
                }
                if self.query.chars().count() + typed.chars().count() <= MAX_QUERY {
                    self.query.push_str(typed);
                    self.highlighted = 0;
                    cx.notify();
                }
            }
        }
    }

    // ── Sizing ───────────────────────────────────────────────────────────────

    /// Height of the add field's extras: the suggestions, or the "no match"
    /// line when something is typed and nothing fits.
    fn extras_height(&self) -> f32 {
        if self.query.is_empty() {
            return 0.0;
        }
        match self.suggestions().len() {
            0 => SUGGEST_GAP + NOTE_HEIGHT,
            n => SUGGEST_GAP + n as f32 * SUGGEST_HEIGHT,
        }
    }

    /// Height the window should be given for the current content.
    pub fn preferred_height(&self) -> Pixels {
        let rows = (1 + self.cities.others.len()) as f32 * ROW_HEIGHT;
        let devices = if self.devices.is_empty() {
            0.0
        } else {
            DEVICES_HEIGHT
        };
        px(2.0 * BORDER
            + HEADER_HEIGHT
            + rows
            + AXIS_HEIGHT
            + SLIDER_HEIGHT
            + ADD_HEIGHT
            + self.extras_height()
            + devices
            + BOTTOM_PAD)
    }

    // ── Pieces ───────────────────────────────────────────────────────────────

    fn header(&self, home: &CityTime, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let scrubbed = self.scrub.is_some();
        let title: SharedString = if scrubbed {
            format!(
                "If it is {} in {}",
                clocks::clock_label(home.local.time()),
                home.name
            )
            .into()
        } else {
            "Now".into()
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(px(HEADER_HEIGHT))
            .pt(px(6.))
            .px(theme::PAD_X)
            .text_size(theme::TEXT_SMALL)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if scrubbed { theme.now_line } else { theme.text })
                    .child(title),
            )
            .child(if scrubbed {
                div()
                    .id("back-to-now")
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .bg(theme.button_bg)
                    .text_size(theme::TEXT_TINY)
                    .text_color(theme.text)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.selected_fill))
                    .on_click(cx.listener(|this, _, _, cx| this.back_to_now(cx)))
                    .child("Back to now")
                    .into_any_element()
            } else {
                div()
                    .text_size(theme::TEXT_TINY)
                    .text_color(theme.tertiary)
                    .child("Drag a bar to try another time")
                    .into_any_element()
            })
    }

    /// One city's day: its working hours on home's clock, and the line marking
    /// the time shown. `ghost` is where "now" is while the line is elsewhere.
    fn day_bar(
        &self,
        index: usize,
        row: &CityTime,
        line: f32,
        ghost: Option<f32>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let band = if row.phase == Phase::Work {
            theme.band_active
        } else {
            theme.band
        };
        let track = self.track.clone();
        div()
            .id(("day-bar", index))
            .relative()
            .w(px(BAR_WIDTH))
            .h(px(BAR_HEIGHT))
            .flex_shrink_0()
            .rounded(px(4.))
            .bg(theme.track)
            .cursor_ew_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.begin_drag(event.position, cx)
                }),
            )
            .children(
                clocks::work_spans(row.offset_minutes)
                    .into_iter()
                    .map(|(from, to)| {
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(from * BAR_WIDTH))
                            .w(px((to - from) * BAR_WIDTH))
                            .rounded(px(3.))
                            .bg(band)
                    }),
            )
            .children(ghost.map(|at| {
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(at * BAR_WIDTH))
                    .w(px(1.))
                    .bg(theme.tertiary)
            }))
            .child(
                div()
                    .absolute()
                    .top(px(-3.))
                    .h(px(BAR_HEIGHT + 6.))
                    .left(px(line * BAR_WIDTH - 1.))
                    .w(px(2.))
                    .rounded(px(1.))
                    .bg(theme.now_line),
            )
            // Every bar shares the same left edge and width, so the first one
            // records them for all.
            .when(index == 0, |el| {
                el.child(
                    canvas(move |bounds, _, _| track.set(Some(bounds)), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                )
            })
    }

    fn city_row(
        &self,
        index: usize,
        row: &CityTime,
        line: f32,
        ghost: Option<f32>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let name = row.name.clone();
        let detail = format!(
            "{} \u{b7} {}",
            clocks::day_label(row.day_delta),
            clocks::offset_label(row.offset_minutes)
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(COLUMN_GAP))
            .h(px(ROW_HEIGHT))
            .px(theme::PAD_X)
            .child(
                div()
                    .w(px(NAME_WIDTH))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(theme::TEXT_BODY)
                                    .line_height(px(17.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .truncate()
                                    .child(SharedString::from(row.name.clone())),
                            )
                            .when(!row.is_home, |el| {
                                el.child(
                                    div()
                                        .id(("remove", index))
                                        .px(px(4.))
                                        .rounded(px(4.))
                                        .text_size(theme::TEXT_SMALL)
                                        .line_height(px(15.))
                                        .text_color(theme.tertiary)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.hover).text_color(theme.text))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.remove(&name, cx)
                                            }),
                                        )
                                        .child("\u{d7}"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(theme::TEXT_TINY)
                            .line_height(px(14.))
                            .text_color(theme.secondary)
                            .child(detail),
                    ),
            )
            .child(self.day_bar(index, row, line, ghost, cx))
            .child(
                div()
                    .w(px(TIME_WIDTH))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if row.phase == Phase::Asleep {
                        theme.tertiary
                    } else {
                        theme.text
                    })
                    .child(clocks::clock_label(row.local.time())),
            )
    }

    /// A row that lines `content` up under the day bars.
    fn under_bars(&self, height: f32, content: impl IntoElement) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .gap(px(COLUMN_GAP))
            .h(px(height))
            .px(theme::PAD_X)
            .child(div().w(px(NAME_WIDTH)).flex_shrink_0())
            .child(content)
    }

    /// Hour labels for the day bars, on home's clock.
    fn axis(&self) -> impl IntoElement {
        let theme = self.theme;
        let labels = [
            (0.0, "12 AM"),
            (0.25, "6 AM"),
            (0.5, "Noon"),
            (0.75, "6 PM"),
        ];
        self.under_bars(
            AXIS_HEIGHT,
            div()
                .relative()
                .w(px(BAR_WIDTH))
                .h(px(AXIS_HEIGHT))
                .text_size(px(9.))
                .line_height(px(AXIS_HEIGHT))
                .text_color(theme.tertiary)
                .children(
                    labels
                        .into_iter()
                        .map(|(at, label)| div().absolute().left(px(at * BAR_WIDTH)).child(label)),
                ),
        )
    }

    /// The slider: the same line as on the bars, with a thumb to grab.
    fn slider(&self, line: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        self.under_bars(
            SLIDER_HEIGHT,
            div()
                .id("slider")
                .relative()
                .w(px(BAR_WIDTH))
                .h(px(SLIDER_HEIGHT))
                .cursor_ew_resize()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        this.begin_drag(event.position, cx)
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .top(px((SLIDER_HEIGHT - 2.) / 2.))
                        .left_0()
                        .w(px(BAR_WIDTH))
                        .h(px(2.))
                        .rounded(px(1.))
                        .bg(theme.track),
                )
                .child(
                    div()
                        .absolute()
                        .top(px((SLIDER_HEIGHT - THUMB) / 2.))
                        .left(px(line * BAR_WIDTH - THUMB / 2.))
                        .size(px(THUMB))
                        .rounded_full()
                        .bg(theme.now_line),
                ),
        )
    }

    fn rule(&self) -> impl IntoElement {
        div().h(px(1.)).mx(theme::PAD_X).bg(self.theme.separator)
    }

    /// The add field and whatever it is offering.
    fn add_city(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let typing = !self.query.is_empty();
        let suggestions = self.suggestions();
        let shown_at = self.shown_at();
        let home = self.cities.home.clone();

        let field = div()
            .mx(theme::PAD_X)
            .h(px(FIELD_HEIGHT))
            .px(px(8.))
            .rounded(px(6.))
            .bg(theme.button_bg)
            .flex()
            .flex_row()
            .items_center()
            .text_size(theme::TEXT_SMALL)
            .child(if typing {
                div()
                    .text_color(theme.text)
                    .child(SharedString::from(self.query.clone()))
            } else {
                div()
                    .text_color(theme.tertiary)
                    .child("Type a city to add it")
            })
            .when(typing, |el| {
                el.child(div().ml(px(1.)).w(px(1.)).h(px(14.)).bg(theme.accent))
            });

        let rows = suggestions.iter().enumerate().map(|(index, city)| {
            let city: &'static City = city;
            // A city in home's own zone becomes home's name, so say that
            // rather than offering what looks like a second row at +0.
            let note = if city.tz == home.tz {
                format!("Renames {}", home.name)
            } else {
                // How far from home the city is at the time being shown.
                let offset = (shown_at.with_timezone(&city.tz).naive_local()
                    - shown_at.with_timezone(&home.tz).naive_local())
                .num_minutes();
                clocks::offset_label(offset)
            };
            div()
                .id(("suggestion", index))
                .mx(theme::PAD_X)
                .h(px(SUGGEST_HEIGHT))
                .px(px(8.))
                .rounded(px(5.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_size(theme::TEXT_SMALL)
                .when(index == self.highlighted, |el| el.bg(theme.selected_fill))
                .cursor_pointer()
                .hover(|s| s.bg(theme.selected_fill))
                .on_click(cx.listener(move |this, _, _, cx| this.add(city, cx)))
                .child(
                    div()
                        .text_color(theme.text)
                        .child(SharedString::from(city.name.clone())),
                )
                .child(
                    div()
                        .text_size(theme::TEXT_TINY)
                        .text_color(theme.tertiary)
                        .child(note),
                )
        });

        div()
            .flex()
            .flex_col()
            .pt(px(ADD_PAD_TOP))
            .child(self.rule())
            .child(div().h(px(ADD_PAD_TOP)))
            .child(field)
            .when(typing, |el| el.child(div().h(px(SUGGEST_GAP))))
            .children(rows)
            .when(typing && suggestions.is_empty(), |el| {
                el.child(
                    div()
                        .mx(theme::PAD_X)
                        .px(px(8.))
                        .h(px(NOTE_HEIGHT))
                        .text_size(theme::TEXT_TINY)
                        .line_height(px(NOTE_HEIGHT))
                        .text_color(theme.tertiary)
                        .child("No city by that name"),
                )
            })
    }

    /// Battery levels of the Mac and its accessories, low ones in red.
    fn devices_line(&self) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .h(px(DEVICES_HEIGHT))
            .pt(px(DEVICES_PAD))
            .overflow_hidden()
            .child(self.rule())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(14.))
                    .px(theme::PAD_X)
                    .pt(px(DEVICES_PAD))
                    .text_size(theme::TEXT_TINY)
                    .line_height(px(DEVICES_LINE))
                    .children(self.devices.iter().map(|device| {
                        div()
                            .flex_shrink_0()
                            .text_color(if device.is_low() {
                                theme.low
                            } else {
                                theme.secondary
                            })
                            .child(device.summary())
                    })),
            )
    }
}

// ── Layout constants ─────────────────────────────────────────────────────────

const BORDER: f32 = 1.0;
const HEADER_HEIGHT: f32 = 40.0;
const ROW_HEIGHT: f32 = 38.0;
const NAME_WIDTH: f32 = 120.0;
const TIME_WIDTH: f32 = 64.0;
const COLUMN_GAP: f32 = 12.0;
const BAR_HEIGHT: f32 = 14.0;
const AXIS_HEIGHT: f32 = 15.0;
const SLIDER_HEIGHT: f32 = 18.0;
const THUMB: f32 = 12.0;
const ADD_PAD_TOP: f32 = 10.0;
const FIELD_HEIGHT: f32 = 26.0;
/// The add block: pad, rule, pad, field.
const ADD_HEIGHT: f32 = ADD_PAD_TOP + 1.0 + ADD_PAD_TOP + FIELD_HEIGHT;
const SUGGEST_GAP: f32 = 4.0;
const SUGGEST_HEIGHT: f32 = 24.0;
const NOTE_HEIGHT: f32 = 20.0;
const DEVICES_PAD: f32 = 9.0;
const DEVICES_LINE: f32 = 15.0;
/// The devices block: pad, rule, pad, one line.
const DEVICES_HEIGHT: f32 = DEVICES_PAD + 1.0 + DEVICES_PAD + DEVICES_LINE;
const BOTTOM_PAD: f32 = 12.0;

/// Width of a day bar: what is left of the panel after the name and time
/// columns, the gaps between them, the padding and the border.
const BAR_WIDTH: f32 =
    380.0 - 2.0 * BORDER - 2.0 * 14.0 - NAME_WIDTH - TIME_WIDTH - 2.0 * COLUMN_GAP;

impl EventEmitter<ClocksEvent> for ClocksPopover {}

impl Focusable for ClocksPopover {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PopoverView for ClocksPopover {
    fn panel_size(&self) -> Size<Pixels> {
        size(theme::CLOCKS_WIDTH, self.preferred_height())
    }
}

impl Render for ClocksPopover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Follow the system appearance; see `Popover::render`.
        let handle = window.window_handle();
        if self.appearance.as_ref().map(|(h, _)| *h) != Some(handle) {
            let this = cx.weak_entity();
            let subscription = window.observe_window_appearance(move |_window, cx| {
                this.update(cx, |_, cx| cx.notify()).ok();
            });
            self.appearance = Some((handle, subscription));
        }
        let theme = Theme::for_appearance(window.appearance());
        if theme != self.theme {
            self.theme = theme;
        }

        let now = (self.now)();
        let live = clocks::home_minute(&self.cities, now) as f32 / clocks::DAY_MINUTES as f32;
        let line = match self.scrub {
            Some(minute) => minute as f32 / clocks::DAY_MINUTES as f32,
            None => live,
        };
        let ghost = self.scrub.map(|_| live);
        let rows = clocks::times(&self.cities, self.shown_at());
        let home = rows
            .iter()
            .find(|r| r.is_home)
            .cloned()
            .expect("home is always in the list");

        let header = self.header(&home, cx);
        let city_rows: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| self.city_row(index, row, line, ghost, cx))
            .collect();
        let slider = self.slider(line, cx);
        let add = self.add_city(cx);
        let devices = (!self.devices.is_empty()).then(|| self.devices_line());

        div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.key_down(event, cx)))
            // A drag that started on a bar keeps going wherever the pointer is.
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !this.dragging {
                    return;
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    this.scrub_to(event.position, cx);
                } else {
                    this.dragging = false;
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .relative()
            .flex()
            .flex_col()
            .w(theme::CLOCKS_WIDTH)
            .min_h(self.preferred_height())
            .bg(theme.bg)
            .rounded(theme::POPOVER_RADIUS)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden()
            .font_family(theme::UI_FAMILY)
            .text_size(theme::TEXT_BODY)
            .text_color(theme.text)
            .child(header)
            .children(city_rows)
            .child(self.axis())
            .child(slider)
            .child(add)
            .children(devices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_day_bars_fill_what_the_columns_leave() {
        let width: f32 = theme::CLOCKS_WIDTH.into();
        let pad: f32 = theme::PAD_X.into();
        assert_eq!(
            BAR_WIDTH,
            width - 2.0 * BORDER - 2.0 * pad - NAME_WIDTH - TIME_WIDTH - 2.0 * COLUMN_GAP
        );
        assert_eq!(BAR_WIDTH, 142.0);
    }

    #[test]
    fn block_heights_add_up() {
        assert_eq!(ADD_HEIGHT, 47.0);
        assert_eq!(DEVICES_HEIGHT, 34.0);
    }

    // ── Driving the panel with real events ───────────────────────────────────

    use std::cell::RefCell;

    use chrono::TimeZone;
    use gpui::{Entity, Keystroke, Modifiers, TestAppContext, VisualTestContext};

    type Saved = Rc<RefCell<Vec<Vec<String>>>>;

    /// The panel in a test window at 5:08 PM in Seattle, focused and drawn,
    /// plus every list it was asked to save.
    fn open(cx: &mut TestAppContext) -> (Entity<ClocksPopover>, Saved, &mut VisualTestContext) {
        let saved: Saved = Rc::new(RefCell::new(Vec::new()));
        let sink = saved.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let view = ClocksPopover::new(
                Cities::stub(),
                Box::new(|| Utc.with_ymd_and_hms(2026, 12, 13, 1, 8, 0).unwrap()),
                Box::new(move |cities: &Cities| {
                    sink.borrow_mut()
                        .push(cities.others.iter().map(|c| c.name.clone()).collect())
                }),
                cx,
            );
            window.focus(&view.focus);
            view
        });
        cx.run_until_parked();
        (view, saved, cx)
    }

    fn press(cx: &mut VisualTestContext, key: &str, typed: Option<&str>) {
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: key.to_string(),
                key_char: typed.map(str::to_string),
            },
            is_held: false,
        });
    }

    fn type_text(cx: &mut VisualTestContext, text: &str) {
        for ch in text.chars() {
            let ch = ch.to_string();
            press(cx, &ch, Some(&ch));
        }
    }

    #[gpui::test]
    fn typing_a_city_and_pressing_enter_adds_and_saves_it(cx: &mut TestAppContext) {
        let (view, saved, cx) = open(cx);
        let before = view.read_with(cx, |v, _| v.preferred_height());

        type_text(cx, "tok");
        view.read_with(cx, |v, _| {
            assert_eq!(v.query, "tok");
            assert_eq!(v.suggestions()[0].name, "Tokyo");
            // The window grows to fit what is offered.
            assert!(v.preferred_height() > before);
        });

        press(cx, "enter", Some("\n"));
        view.read_with(cx, |v, _| {
            assert_eq!(v.query, "");
            assert_eq!(
                v.cities.names(),
                ["Seattle", "London", "Paris", "Perth", "Tokyo"]
            );
            // One more row than before.
            assert_eq!(v.preferred_height(), before + px(ROW_HEIGHT));
        });
        assert_eq!(
            saved.borrow().last().unwrap(),
            &["London", "Paris", "Perth", "Tokyo"]
        );
    }

    #[gpui::test]
    fn arrows_pick_a_suggestion_and_backspace_edits(cx: &mut TestAppContext) {
        let (view, _, cx) = open(cx);
        type_text(cx, "ber");
        let second = view.read_with(cx, |v, _| v.suggestions()[1].name.clone());
        assert_eq!(second, "Bermuda");
        press(cx, "down", None);
        press(cx, "enter", Some("\n"));
        view.read_with(cx, |v, _| {
            assert!(v.cities.names().contains(&second.as_str()))
        });

        type_text(cx, "zzq");
        view.read_with(cx, |v, _| assert!(v.suggestions().is_empty()));
        // Enter with nothing offered adds nothing.
        press(cx, "enter", Some("\n"));
        press(cx, "backspace", None);
        view.read_with(cx, |v, _| {
            assert_eq!(v.query, "zz");
            assert_eq!(v.cities.others.len(), 4);
        });
    }

    #[gpui::test]
    fn a_city_already_listed_is_not_offered_and_one_at_home_renames_it(cx: &mut TestAppContext) {
        let (view, saved, cx) = open(cx);
        type_text(cx, "perth");
        view.read_with(cx, |v, _| assert!(v.suggestions().is_empty()));
        press(cx, "escape", None);
        view.read_with(cx, |v, _| assert_eq!(v.query, ""));

        type_text(cx, "portland");
        press(cx, "enter", Some("\n"));
        view.read_with(cx, |v, _| {
            assert_eq!(v.cities.home.name, "Portland");
            assert_eq!(v.cities.others.len(), 3);
        });
        assert_eq!(saved.borrow().len(), 1);
    }

    #[gpui::test]
    fn dragging_a_day_bar_moves_the_time_everywhere(cx: &mut TestAppContext) {
        let (view, _, cx) = open(cx);
        let track = view
            .read_with(cx, |v, _| v.track.get())
            .expect("the first draw records where the bars are");
        assert_eq!(track.size.width, px(BAR_WIDTH));
        let at = |fraction: f32| {
            gpui::point(
                track.origin.x + track.size.width * fraction,
                track.origin.y + track.size.height / 2.,
            )
        };

        // Press at 9 AM, drag to noon, let go.
        cx.simulate_mouse_down(at(0.375), MouseButton::Left, Modifiers::default());
        view.read_with(cx, |v, _| assert_eq!(v.scrub, Some(9 * 60)));
        cx.simulate_mouse_move(at(0.5), Some(MouseButton::Left), Modifiers::default());
        view.read_with(cx, |v, _| {
            assert_eq!(v.scrub, Some(12 * 60));
            let rows = clocks::times(&v.cities, v.shown_at());
            assert_eq!(clocks::clock_label(rows[1].local.time()), "8:00 PM");
        });
        cx.simulate_mouse_up(at(0.5), MouseButton::Left, Modifiers::default());

        // Moving the pointer afterwards is not a drag.
        cx.simulate_mouse_move(at(0.9), None, Modifiers::default());
        view.read_with(cx, |v, _| assert_eq!(v.scrub, Some(12 * 60)));

        // Past either end of the bar pins to that end of the day.
        cx.simulate_mouse_down(at(0.9), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(at(1.4), Some(MouseButton::Left), Modifiers::default());
        view.read_with(cx, |v, _| assert_eq!(v.scrub, Some(clocks::DAY_MINUTES)));
        cx.simulate_mouse_move(at(-0.5), Some(MouseButton::Left), Modifiers::default());
        view.read_with(cx, |v, _| assert_eq!(v.scrub, Some(0)));
        cx.simulate_mouse_up(at(-0.5), MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn arrow_keys_step_the_time_and_escape_unwinds(cx: &mut TestAppContext) {
        let (view, _, cx) = open(cx);
        let closed = Rc::new(Cell::new(false));
        cx.update(|_, cx| {
            let closed = closed.clone();
            cx.subscribe(&view, move |_, event, _| match event {
                ClocksEvent::Close => closed.set(true),
            })
            .detach();
        });

        // 5:08 PM rounds down to 5:00, then one step later.
        press(cx, "right", None);
        view.read_with(cx, |v, _| assert_eq!(v.scrub, Some(17 * 60 + 15)));
        press(cx, "left", None);
        press(cx, "left", None);
        view.read_with(cx, |v, _| assert_eq!(v.scrub, Some(16 * 60 + 45)));

        // Esc goes back to now first, and only then closes.
        press(cx, "escape", None);
        view.read_with(cx, |v, _| assert_eq!(v.scrub, None));
        assert!(!closed.get());
        press(cx, "escape", None);
        assert!(closed.get());
    }

    #[gpui::test]
    fn removing_a_city_saves_the_shorter_list(cx: &mut TestAppContext) {
        let (view, saved, cx) = open(cx);
        view.update(cx, |v, cx| v.remove("Paris", cx));
        assert_eq!(saved.borrow().last().unwrap(), &["London", "Perth"]);
        view.read_with(cx, |v, _| assert_eq!(v.cities.others.len(), 2));
    }
}
