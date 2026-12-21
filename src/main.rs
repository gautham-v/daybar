//! daybar — a macOS menu bar calendar, with the next meeting written beside
//! it, and world clocks, a low-battery warning, waiting Slack messages and
//! recent Google Docs as items of their own.
//!
//! This file owns the plumbing only: the activation policy, the status items,
//! the popover windows, and the refresh schedule. The views live in
//! `daybar::ui`, the data in `daybar::calendar`, `daybar::clocks`,
//! `daybar::battery`, `daybar::slack` and `daybar::docs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration as StdDuration, Instant, SystemTime};

use chrono::{Datelike, Local, NaiveDate};
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use futures::StreamExt;
use gpui::{
    point, px, App, AppContext, Application, AsyncApp, Bounds, Entity, Focusable, Pixels, Size,
    Subscription, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions,
};
use objc2::MainThreadMarker;

use daybar::battery::{self, Device};
use daybar::calendar::{eventkit::EventKitSource, stub::StubSource, CalendarSource, CalendarStore};
use daybar::clocks::Cities;
use daybar::docs::{self, Doc};
use daybar::menu_bar_icon;
use daybar::model;
use daybar::notes::Library;
use daybar::prefs;
use daybar::slack::{self, Action, Badge, Listing, Reply, Waiting};
use daybar::status_item::{
    ActionItem, InfoItem, ListItem, ListRow, ScreenRect, StatusItem, StatusItemEvent,
};
use daybar::ui::clocks_popover::{ClocksEvent, ClocksPopover};
use daybar::ui::icons::Assets;
use daybar::ui::popover::{self, Popover, PopoverEvent};
use daybar::ui::theme;
use daybar::ui::PopoverView;

/// How often the calendar is refetched while the app runs.
const REFRESH_EVERY: StdDuration = StdDuration::from_secs(5 * 60);
/// How often we check whether the date rolled over (so the menu bar number and
/// "today" stay right without waiting for the 5-minute refresh). An open
/// clocks panel is redrawn on the same tick, which keeps its minutes current.
const DATE_TICK: StdDuration = StdDuration::from_secs(30);
/// Until the calendar has been read once there is no next meeting to write
/// in the menu bar; look again this soon, so it appears with the first read.
const FIRST_LOAD_TICK: StdDuration = StdDuration::from_secs(1);
/// How often battery levels are read. They move slowly; a minute is plenty.
const BATTERY_EVERY: StdDuration = StdDuration::from_secs(60);
/// How often Slack's Dock badge is read. A waiting message should show up
/// within a few seconds, and the read is one short-lived command.
const SLACK_EVERY: StdDuration = StdDuration::from_secs(5);

/// The least time between two runs of the command that lists who is waiting
/// in Slack, when it is the badge changing that asks for one. Each run costs
/// its owner something, and a busy channel can move the badge every second.
const SLACK_LIST_EVERY: StdDuration = StdDuration::from_secs(60);

/// What the Slack item's one task is told about.
enum SlackEvent {
    /// The badge as just read. Sent after every read, changed or not.
    Badge(Badge),
    /// A switch in the "···" menu was flipped.
    Redraw,
    /// A row of the item's menu was clicked.
    Pick(Action),
    /// The list command finished; `None` when it failed.
    Listed(Option<Vec<Waiting>>),
    /// The draft command finished for the message with this id.
    Drafted(String, Option<String>),
}
/// How often the browser history is checked for a change. Only its
/// modification time is looked at unless it moved.
const DOCS_EVERY: StdDuration = StdDuration::from_secs(10);
/// How many recent documents the menu lists.
const DOCS_SHOWN: usize = 8;
/// Keep the popover this far from the screen edges.
const SCREEN_MARGIN: f32 = 8.0;
/// A status-item click that lands this soon after the popover closed itself is
/// the click that closed it; swallow it rather than reopening.
const TOGGLE_GRACE: StdDuration = StdDuration::from_millis(250);

/// A popover's window, when one is open. Shared by the click loop, the
/// dismissal subscriptions and the resize observer.
type WindowSlot<V> = Rc<RefCell<Option<WindowHandle<V>>>>;

fn main() {
    Application::new().with_assets(Assets).run(|cx: &mut App| {
        let mtm = MainThreadMarker::new().expect("gpui runs its callbacks on the main thread");
        daybar::status_item::set_accessory_activation_policy(mtm);
        popover::bind_keys(cx);

        // DAYBAR_STUB=1 runs the real bundle over deterministic stub data: for
        // screenshots and for poking at the UI without touching Calendar.app,
        // the saved cities or the real battery levels.
        let stub = std::env::var_os("DAYBAR_STUB").is_some();
        let source: Box<dyn CalendarSource + Send> = if stub {
            Box::new(StubSource::new())
        } else {
            Box::new(EventKitSource::new())
        };
        let store = CalendarStore::new(source);

        let today = Local::now().date_naive();
        let (item, clicks) = StatusItem::new(mtm, today.day());
        // Held for the life of the process; dropping it removes the menu bar item.
        let item = Rc::new(item);

        // One popover entity for the whole run: it keeps the provider closure
        // and is re-rendered into whatever window is open.
        let popover = {
            let store = store.clone();
            let access = store.clone();
            let bounds = store.clone();
            cx.new(|cx| {
                Popover::with_system_clock(Box::new(move |date| store.events_on(date)), cx)
                    .with_access(Box::new(move || access.access_state()))
                    .with_bounds(Box::new(move || bounds.window()))
                    .with_notes(Library::new(prefs::notes_folder()), prefs::user_name())
            })
        };
        let window: WindowSlot<Popover> = Rc::new(RefCell::new(None));

        // World clocks. Created after the calendar item, so it sits to its left.
        let (clocks_item, clocks_clicks) =
            StatusItem::with_image(mtm, &menu_bar_icon::globe_image(), Some("DaybarClocks"));
        let clocks_item = Rc::new(clocks_item);
        clocks_item.set_visible(prefs::show_clocks());
        let clocks = cx.new(|cx| {
            if stub {
                ClocksPopover::with_system_clock(Cities::stub(), Box::new(|_| {}), cx)
            } else {
                ClocksPopover::with_system_clock(
                    prefs::load_cities(),
                    Box::new(prefs::save_cities),
                    cx,
                )
            }
        });
        let clocks_window: WindowSlot<ClocksPopover> = Rc::new(RefCell::new(None));

        // Low battery. In the menu bar only while a device is low.
        let battery_item = Rc::new(InfoItem::new(mtm, "DaybarBattery"));
        // The last levels read, so flipping the switch in the menu can show or
        // hide the item without waiting for the next read.
        let levels: Rc<RefCell<Vec<Device>>> = Rc::new(RefCell::new(Vec::new()));

        // Slack. In the menu bar only while direct messages or mentions wait.
        let slack_item = Rc::new(ActionItem::new(mtm, "DaybarSlack", slack::open));
        // Everything about the item goes through one task, fed by this.
        let (slack_tx, slack_rx) = mpsc::unbounded::<SlackEvent>();

        // Recent Google Docs. The menu is filled by the loop further down.
        let docs_item = Rc::new(ListItem::new(
            mtm,
            &menu_bar_icon::docs_image(),
            "DaybarDocs",
        ));
        docs_item.set_visible(prefs::show_docs());
        show_docs(mtm, &docs_item, &[], today);

        // Whoever is logged in, to drop their name from one-to-one titles.
        let me = prefs::user_name();

        // Esc (and anything else the view treats as a dismissal) closes.
        cx.subscribe(&popover, {
            let window = window.clone();
            let store = store.clone();
            let clocks_item = clocks_item.clone();
            let clocks_window = clocks_window.clone();
            let battery_item = battery_item.clone();
            let levels = levels.clone();
            let item = item.clone();
            let slack_tx = slack_tx.clone();
            let docs_item = docs_item.clone();
            let me = me.clone();
            move |popover, event, cx| match event {
                PopoverEvent::Close => {
                    close_popover(&window, cx);
                }
                // The "···" menu's Refresh item: refetch without closing.
                PopoverEvent::Refresh => {
                    refresh_in_background(cx, store.clone(), popover, false);
                }
                // The "···" menu's switches for the label and the other items.
                PopoverEvent::ItemsChanged => {
                    show_next_meeting(mtm, &item, &store, &me);
                    let _ = slack_tx.unbounded_send(SlackEvent::Redraw);
                    docs_item.set_visible(prefs::show_docs());
                    let show_clocks = prefs::show_clocks();
                    clocks_item.set_visible(show_clocks);
                    if !show_clocks {
                        close_popover(&clocks_window, cx);
                    }
                    show_low_battery(mtm, &battery_item, &levels.borrow());
                }
            }
        })
        .detach();
        cx.subscribe(&clocks, {
            let clocks_window = clocks_window.clone();
            move |_, event, cx| match event {
                ClocksEvent::Close => {
                    close_popover(&clocks_window, cx);
                }
            }
        })
        .detach();

        // Both panels grow and shrink with their content.
        keep_sized(cx, &popover, &window);
        keep_sized(cx, &clocks, &clocks_window);

        // First load: this is the call that raises the calendar-access prompt.
        refresh_in_background(cx, store.clone(), popover.clone(), true);

        // Periodic refresh.
        cx.spawn({
            let store = store.clone();
            let popover = popover.clone();
            async move |cx| loop {
                cx.background_executor().timer(REFRESH_EVERY).await;
                let store = store.clone();
                cx.background_executor()
                    .spawn(async move { store.refresh() })
                    .await;
                if cx
                    .update(|cx| popover.update(cx, |_, cx| cx.notify()))
                    .is_err()
                {
                    break; // app is shutting down
                }
            }
        })
        .detach();

        // The half-minute tick: the next meeting beside the glyph, and date
        // rollover, which keeps the menu bar number honest past midnight.
        cx.spawn({
            let item = item.clone();
            let store = store.clone();
            let popover = popover.clone();
            let clocks = clocks.clone();
            let me = me.clone();
            let mut shown = today;
            async move |cx| loop {
                let wait = if store.generation() == 0 {
                    FIRST_LOAD_TICK
                } else {
                    DATE_TICK
                };
                cx.background_executor().timer(wait).await;
                // The clocks panel shows minutes; redraw it if it is open.
                if cx
                    .update(|cx| {
                        clocks.update(cx, |_, cx| cx.notify());
                        show_next_meeting(mtm, &item, &store, &me);
                    })
                    .is_err()
                {
                    break;
                }
                let now = Local::now().date_naive();
                if now == shown {
                    continue;
                }
                shown = now;
                if cx
                    .update(|cx| {
                        if let Some(mtm) = MainThreadMarker::new() {
                            item.set_day_number(mtm, now.day());
                        }
                        popover.update(cx, |_, cx| cx.notify());
                    })
                    .is_err()
                {
                    break;
                }
                // The cached window is anchored on "today"; slide it.
                let store = store.clone();
                cx.background_executor()
                    .spawn(async move { store.refresh() })
                    .await;
            }
        })
        .detach();

        // Battery levels: read now, then every minute.
        cx.spawn({
            let battery_item = battery_item.clone();
            let levels = levels.clone();
            let clocks = clocks.clone();
            async move |cx| loop {
                let read = if stub {
                    battery::stub()
                } else {
                    // `pmset` is a subprocess; keep it off the main thread.
                    cx.background_executor()
                        .spawn(async { battery::read() })
                        .await
                };
                let applied = cx.update(|cx| {
                    show_low_battery(mtm, &battery_item, &read);
                    *levels.borrow_mut() = read.clone();
                    clocks.update(cx, |this, cx| this.set_devices(read, cx));
                });
                if applied.is_err() {
                    break; // app is shutting down
                }
                cx.background_executor().timer(BATTERY_EVERY).await;
            }
        })
        .detach();

        // Slack's badge: read now, then every few seconds while the switch is on.
        cx.spawn({
            let slack_tx = slack_tx.clone();
            async move |cx| loop {
                let badge = if !prefs::show_slack() {
                    Badge::None
                } else if stub {
                    slack::stub()
                } else {
                    // `lsappinfo` is a subprocess; keep it off the main thread.
                    cx.background_executor()
                        .spawn(async { slack::read() })
                        .await
                };
                if slack_tx.unbounded_send(SlackEvent::Badge(badge)).is_err() {
                    break; // app is shutting down
                }
                cx.background_executor().timer(SLACK_EVERY).await;
            }
        })
        .detach();

        // The Slack item itself: what the badge, the menu and the commands
        // report, turned into what the item shows.
        cx.spawn({
            let slack_item = slack_item.clone();
            let slack_tx = slack_tx.clone();
            async move |cx| {
                let mut events = slack_rx;
                let mut state = slack::State::default();
                // What is in the menu bar now, to skip redrawing the same.
                let mut shown: Option<(slack::State, bool, bool)> = None;
                // The count the list was last asked for, and when.
                let mut listed_for: Option<u32> = None;
                let mut list_started: Option<Instant> = None;
                while let Some(event) = events.next().await {
                    // Read each time, so the setting takes effect at once.
                    // Stub runs need no command: they use made-up answers.
                    let command = if stub {
                        Some(Vec::new())
                    } else {
                        prefs::slack_command()
                    };
                    let mut list = false;
                    match event {
                        SlackEvent::Badge(badge) => {
                            state.badge = badge;
                            match badge.waiting() {
                                None => {
                                    state.rows.clear();
                                    state.listing = Listing::Idle;
                                    listed_for = None;
                                }
                                count => {
                                    let rested = list_started
                                        .is_none_or(|at| at.elapsed() >= SLACK_LIST_EVERY);
                                    list = listed_for != count && rested;
                                }
                            }
                        }
                        SlackEvent::Redraw => {}
                        SlackEvent::Pick(Action::Refresh) => list = true,
                        SlackEvent::Pick(Action::OpenSlack) => slack::open(),
                        SlackEvent::Pick(Action::Open(url)) => slack::open_message(&url),
                        SlackEvent::Pick(Action::Draft(id)) => {
                            start_drafts(cx, &mut state, vec![id], &command, stub, &slack_tx);
                        }
                        SlackEvent::Pick(Action::DraftAll) => {
                            let ids = state.undrafted();
                            start_drafts(cx, &mut state, ids, &command, stub, &slack_tx);
                        }
                        SlackEvent::Listed(Some(fresh)) => {
                            state.rows = slack::merge(&state.rows, fresh);
                            state.listing = Listing::Done;
                        }
                        SlackEvent::Listed(None) => state.listing = Listing::Failed,
                        SlackEvent::Drafted(id, draft) => {
                            state.set_reply(&id, draft.map_or(Reply::Failed, Reply::Ready));
                        }
                    }

                    if let (true, Some(count), Some(command)) =
                        (list, state.badge.waiting(), command.clone())
                    {
                        if state.listing != Listing::Running {
                            state.listing = Listing::Running;
                            listed_for = Some(count);
                            list_started = Some(Instant::now());
                            let tx = slack_tx.clone();
                            cx.background_executor()
                                .spawn(async move {
                                    let found = if stub {
                                        Some(slack::stub_list())
                                    } else {
                                        slack::list(&command, count)
                                    };
                                    let _ = tx.unbounded_send(SlackEvent::Listed(found));
                                })
                                .detach();
                        }
                    }

                    let visible = prefs::show_slack() && state.badge.waiting().is_some();
                    let now_shown = Some((state.clone(), command.is_some(), visible));
                    if now_shown != shown {
                        shown = now_shown;
                        let menu = command.is_some();
                        if cx
                            .update(|_| {
                                show_slack(mtm, &slack_item, &state, visible, menu, &slack_tx)
                            })
                            .is_err()
                        {
                            break; // app is shutting down
                        }
                    }
                }
            }
        })
        .detach();

        // Recent documents: reread when the browser history has changed, and
        // when the day has (the rows say "Today" and weekdays).
        cx.spawn({
            let docs_item = docs_item.clone();
            async move |cx| {
                let mut seen: Option<(Option<SystemTime>, NaiveDate)> = None;
                let mut listed: Option<(Vec<Doc>, NaiveDate)> = None;
                loop {
                    if prefs::show_docs() {
                        let today = Local::now().date_naive();
                        let stamp = if stub {
                            None
                        } else {
                            cx.background_executor()
                                .spawn(async { docs::stamp() })
                                .await
                        };
                        if seen != Some((stamp, today)) {
                            seen = Some((stamp, today));
                            let found = if stub {
                                docs::stub(today)
                            } else {
                                // A file copy and a subprocess; off the main thread.
                                cx.background_executor()
                                    .spawn(async { docs::recent(DOCS_SHOWN) })
                                    .await
                            };
                            // Most history changes are not a document being
                            // opened; leave the menu alone for those.
                            let now_listed = Some((found, today));
                            if now_listed != listed {
                                listed = now_listed;
                                let (found, _) = listed.as_ref().expect("just set");
                                if cx
                                    .update(|_| show_docs(mtm, &docs_item, found, today))
                                    .is_err()
                                {
                                    break; // app is shutting down
                                }
                            }
                        }
                    }
                    cx.background_executor().timer(DOCS_EVERY).await;
                }
            }
        })
        .detach();

        run_clicks(cx, mtm, item, clicks, popover.clone(), window, {
            let popover = popover.clone();
            move |cx| {
                popover.update(cx, |this, cx| this.reset(cx));
                // Opening always re-reads the calendar.
                // Access was already prompted for at startup; a prompt
                // here would block the refresh behind a modal the user
                // may ignore.
                refresh_in_background(cx, store.clone(), popover.clone(), false);
            }
        });
        run_clicks(
            cx,
            mtm,
            clocks_item,
            clocks_clicks,
            clocks.clone(),
            clocks_window,
            move |cx| clocks.update(cx, |this, cx| this.reset(cx)),
        );
    });
}

/// Put the low-battery item in the menu bar when a device is low and the
/// switch is on, and take it out otherwise.
fn show_low_battery(mtm: MainThreadMarker, item: &InfoItem, devices: &[Device]) {
    let low: Vec<_> = battery::low(devices)
        .iter()
        .map(|d| (d.kind, d.percent))
        .collect();
    let image = prefs::show_low_battery()
        .then(|| menu_bar_icon::low_battery_image(&low))
        .flatten();
    match image {
        Some(image) => {
            let lines: Vec<String> = devices.iter().map(Device::summary).collect();
            item.show(mtm, &image, &lines);
        }
        None => item.hide(),
    }
}

/// Write the next meeting beside the calendar glyph, or take the text away
/// when the switch is off or the calendar has not been (or cannot be) read.
fn show_next_meeting(mtm: MainThreadMarker, item: &StatusItem, store: &CalendarStore, me: &str) {
    let readable = store.generation() > 0 && store.access_state().can_read();
    let text = if prefs::show_next_meeting() && readable {
        let now = Local::now().naive_local();
        model::menu_bar_label(&store.events_on(now.date()), now, me)
    } else {
        String::new()
    };
    item.set_label(mtm, &text);
}

/// Put the Slack item in the menu bar while direct messages or mentions are
/// waiting and the switch is on, and take it out otherwise. With `menu`, a
/// click opens the list of who is waiting; without, it opens Slack.
fn show_slack(
    mtm: MainThreadMarker,
    item: &ActionItem,
    state: &slack::State,
    visible: bool,
    menu: bool,
    tx: &UnboundedSender<SlackEvent>,
) {
    if !visible {
        item.hide();
        return;
    }
    item.show(
        mtm,
        &menu_bar_icon::slack_image(state.mark()),
        &state.summary(),
    );
    if !menu {
        item.clear_menu();
        return;
    }
    let model = state.menu();
    let rows: Vec<ListRow> = model
        .rows
        .iter()
        .map(|row| ListRow {
            title: row.title.clone(),
            detail: row.detail.clone(),
            subtitle: row.subtitle.clone(),
            image: None,
        })
        .collect();
    let extra: Vec<&str> = model
        .extra
        .iter()
        .map(|(label, _)| label.as_str())
        .collect();
    // Rows first, then the extras: the order the menu numbers them in.
    let actions: Vec<Action> = model
        .rows
        .iter()
        .map(|row| row.action.clone())
        .chain(model.extra.iter().map(|(_, action)| action.clone()))
        .collect();
    let tx = tx.clone();
    item.set_menu(
        mtm,
        &model.heading,
        &rows,
        &model.empty,
        &extra,
        move |index| {
            if let Some(action) = actions.get(index) {
                let _ = tx.unbounded_send(SlackEvent::Pick(action.clone()));
            }
        },
    );
}

/// Mark the messages with these ids as being drafted and run the draft
/// command for each, one after the other, reporting back as each finishes.
fn start_drafts(
    cx: &AsyncApp,
    state: &mut slack::State,
    ids: Vec<String>,
    command: &Option<Vec<String>>,
    stub: bool,
    tx: &UnboundedSender<SlackEvent>,
) {
    let Some(command) = command.clone() else {
        return;
    };
    for id in &ids {
        state.set_reply(id, Reply::Drafting);
    }
    let tx = tx.clone();
    cx.background_executor()
        .spawn(async move {
            for id in ids {
                let draft = if stub {
                    slack::stub_draft()
                } else {
                    slack::draft(&command, &id)
                };
                let _ = tx.unbounded_send(SlackEvent::Drafted(id, draft));
            }
        })
        .detach();
}

/// Fill the recent-documents menu. A click opens the document in the default
/// browser; the last row opens Google Drive.
fn show_docs(mtm: MainThreadMarker, item: &ListItem, found: &[Doc], today: NaiveDate) {
    let marker = prefs::docs_tab_marker();
    let urls: Vec<String> = found
        .iter()
        .map(|doc| doc.open_url(marker.as_deref()))
        .collect();
    let rows: Vec<ListRow> = found
        .iter()
        .map(|doc| ListRow {
            title: doc.title.clone(),
            detail: docs::day_label(doc.visited.date(), today),
            subtitle: String::new(),
            image: Some(menu_bar_icon::doc_row_image(doc.kind)),
        })
        .collect();
    item.set_rows(
        mtm,
        "Recently opened",
        &rows,
        "No Google Docs in Firefox's history yet",
        &["Open Google Drive"],
        move |index| docs::open(urls.get(index).map_or(docs::DRIVE_URL, String::as_str)),
    );
}

/// Keep a popover's window sized to its view: the calendar's list grows and
/// shrinks with the day, the clocks panel with its cities and suggestions.
fn keep_sized<V: PopoverView>(cx: &mut App, view: &Entity<V>, window: &WindowSlot<V>) {
    cx.observe(view, {
        let window = window.clone();
        move |view, cx| {
            let Some(handle) = *window.borrow() else {
                return;
            };
            let size = view.read(cx).panel_size();
            let _ = handle.update(cx, |_, window, _| window.resize(size));
        }
    })
    .detach();
}

/// Drive one status item: a click opens its popover under it, a second click
/// or a click anywhere else closes it. `on_open` runs just before the window
/// is shown, to put the view back in its starting state.
fn run_clicks<V: PopoverView>(
    cx: &mut App,
    mtm: MainThreadMarker,
    item: Rc<StatusItem>,
    mut clicks: UnboundedReceiver<StatusItemEvent>,
    view: Entity<V>,
    window: WindowSlot<V>,
    on_open: impl Fn(&mut App) + 'static,
) {
    // When the popover closed itself (focus loss). A click on the status
    // item takes focus away first, so without this the close-then-click
    // ordering would read as "nothing was open" and reopen immediately.
    let closed_at: Rc<Cell<Option<std::time::Instant>>> = Rc::new(Cell::new(None));
    // Replaced on every open so the previous window's observer is dropped.
    let activation: Rc<RefCell<Option<Subscription>>> = Rc::new(RefCell::new(None));

    cx.spawn(async move |cx| {
        while let Some(event) = clicks.next().await {
            if event == StatusItemEvent::ClickedOutside {
                if cx.update(|cx| close_popover(&window, cx)).is_err() {
                    break;
                }
                continue;
            }

            let anchor = item.screen_rect(mtm);
            let result = cx.update(|cx| {
                // A click while the popover is up is a toggle.
                if close_popover(&window, cx) {
                    closed_at.set(None);
                    return;
                }
                // The panel may have closed itself on focus loss a
                // moment ago because of *this* click; don't reopen.
                if closed_at.take().is_some_and(|t| t.elapsed() < TOGGLE_GRACE) {
                    return;
                }
                on_open(cx);
                match open_popover(cx, anchor, view.clone(), &activation, &window, &closed_at) {
                    Ok(handle) => *window.borrow_mut() = Some(handle),
                    Err(err) => eprintln!("daybar: could not open popover: {err}"),
                }
            });
            if result.is_err() {
                break; // app is shutting down
            }
        }
    })
    .detach();
}

/// Fetch the calendar off the main thread, then re-render the popover.
///
/// `prompt` asks for calendar access first; that call blocks while the system
/// prompt is up, which is exactly why it runs on the background executor.
fn refresh_in_background(
    cx: &mut App,
    store: CalendarStore,
    popover: Entity<Popover>,
    prompt: bool,
) {
    cx.spawn(async move |cx| {
        let worker = store.clone();
        cx.background_executor()
            .spawn(async move {
                if prompt {
                    worker.request_access();
                }
                worker.refresh();
            })
            .await;
        let _ = cx.update(|cx| popover.update(cx, |_, cx| cx.notify()));
    })
    .detach();
}

/// Close the popover if one is open. Returns whether it closed something.
fn close_popover<V: 'static>(window: &WindowSlot<V>, cx: &mut App) -> bool {
    let handle = window.borrow_mut().take();
    match handle {
        // A stale handle (the window is already gone) updates with an error;
        // that counts as "nothing was open".
        Some(handle) => handle.update(cx, |_, w, _| w.remove_window()).is_ok(),
        None => false,
    }
}

fn open_popover<V: PopoverView>(
    cx: &mut App,
    anchor: Option<ScreenRect>,
    popover: Entity<V>,
    activation: &Rc<RefCell<Option<Subscription>>>,
    window_slot: &WindowSlot<V>,
    closed_at: &Rc<Cell<Option<std::time::Instant>>>,
) -> anyhow::Result<WindowHandle<V>> {
    let bounds = popover_bounds(cx, anchor, popover.read(cx).panel_size());

    let activation = activation.clone();
    let window_slot = window_slot.clone();
    let closed_at = closed_at.clone();
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: true,
            show: true,
            // PopUp maps to a borderless NSPanel with the non-activating style
            // mask on macOS, which is exactly the menu-bar popover behavior.
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            window_min_size: None,
            display_id: None,
            app_id: None,
            window_decorations: None,
            tabbing_identifier: None,
        },
        |window, cx| {
            let subscription = popover.update(cx, |_, cx| {
                // gpui fires this observer once at registration, before the
                // panel is key; only treat deactivation as a dismissal after
                // the window has genuinely been active.
                let was_active = Cell::new(false);
                cx.observe_window_activation(window, move |_, window, _| {
                    if window.is_window_active() {
                        was_active.set(true);
                    } else if was_active.get() {
                        // Clear the slot too, or the next status-item click
                        // finds a dead handle and reopens instead of toggling.
                        *window_slot.borrow_mut() = None;
                        closed_at.set(Some(std::time::Instant::now()));
                        window.remove_window();
                    }
                })
            });
            // Dropping the previous window's observer.
            *activation.borrow_mut() = Some(subscription);

            window.focus(&popover.focus_handle(cx));
            popover.clone()
        },
    )?;

    // The panel is non-activating, so ask AppKit to make it key explicitly.
    handle.update(cx, |_, window, _| window.activate_window())?;
    Ok(handle)
}

/// Place the popover directly under the status item, clamped to the screen.
fn popover_bounds(cx: &App, anchor: Option<ScreenRect>, popover: Size<Pixels>) -> Bounds<Pixels> {
    let display_bounds = cx.primary_display().map(|d| d.bounds()).unwrap_or(Bounds {
        origin: point(px(0.), px(0.)),
        size: gpui::size(px(1440.), px(900.)),
    });
    let screen_width: f32 = display_bounds.size.width.into();

    let width: f32 = popover.width.into();
    let gap: f32 = theme::POPOVER_TOP_GAP.into();

    let (x, y) = match anchor {
        Some(a) => {
            let centered = a.x + a.width / 2.0 - width / 2.0;
            let max_x = (screen_width - width - SCREEN_MARGIN).max(SCREEN_MARGIN);
            (centered.clamp(SCREEN_MARGIN, max_x), a.y + a.height + gap)
        }
        // No status item frame (shouldn't happen): hug the top-right corner.
        None => (screen_width - width - SCREEN_MARGIN, 28.0 + gap),
    };

    Bounds {
        origin: point(px(x), px(y)),
        size: popover,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, width: f32) -> ScreenRect {
        ScreenRect {
            x,
            y: 0.0,
            width,
            height: 24.0,
        }
    }

    #[test]
    fn anchor_math_centers_under_the_item() {
        let a = rect(1000.0, 60.0);
        let width: f32 = theme::POPOVER_WIDTH.into();
        let centered = a.x + a.width / 2.0 - width / 2.0;
        assert_eq!(centered, 1000.0 + 30.0 - width / 2.0);
    }

    #[test]
    fn anchor_math_clamps_to_the_right_edge() {
        let screen_width = 1440.0_f32;
        let width: f32 = theme::POPOVER_WIDTH.into();
        let a = rect(1400.0, 40.0);
        let centered = a.x + a.width / 2.0 - width / 2.0;
        let max_x = (screen_width - width - SCREEN_MARGIN).max(SCREEN_MARGIN);
        assert_eq!(centered.clamp(SCREEN_MARGIN, max_x), 1440.0 - width - 8.0);
    }
}
