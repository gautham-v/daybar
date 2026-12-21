//! All the Cocoa glue lives here: activation policy, the `NSStatusItem`, and
//! the bridge from an AppKit click back into gpui.
//!
//! The bridge is deliberately dumb: the status item's target/action is a tiny
//! `objc2` class that owns an unbounded channel sender and pushes a
//! [`StatusItemEvent`] on every click. `main.rs` drains that channel from a
//! gpui task, so nothing AppKit-shaped leaks into the views.

use block2::RcBlock;
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadMarker};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSAttributedStringNSStringDrawing,
    NSCellImagePosition, NSColor, NSControl, NSEvent, NSEventMask, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSImage, NSMenu, NSMenuItem, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSScreen, NSStatusBar, NSStatusItem, NSTextAlignment, NSTextTab,
    NSVariableStatusItemLength,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSMutableAttributedString, NSPoint, NSRect, NSString,
};

use crate::menu_bar_icon;

/// What the status item tells the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusItemEvent {
    /// The user clicked the menu bar item.
    Clicked,
    /// The user clicked somewhere outside this app; the popover should dismiss.
    ///
    /// A non-activating panel never makes daybar the active app, so AppKit's
    /// resign-key notification is not a reliable "clicked outside" signal — a
    /// global event monitor is. Global monitors never see our own app's
    /// clicks, so clicking the status item itself does not produce this.
    ClickedOutside,
}

/// A rectangle in gpui's screen coordinate space (top-left origin, y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

struct TargetIvars {
    tx: UnboundedSender<StatusItemEvent>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "DaybarStatusItemTarget"]
    #[ivars = TargetIvars]
    struct StatusItemTarget;

    unsafe impl NSObjectProtocol for StatusItemTarget {}

    impl StatusItemTarget {
        #[unsafe(method(daybarStatusItemClicked:))]
        fn clicked(&self, _sender: *mut AnyObject) {
            // Unbounded send only fails once the receiver is gone, which means
            // the app is shutting down — dropping the click is correct then.
            let _ = self.ivars().tx.unbounded_send(StatusItemEvent::Clicked);
        }
    }
);

impl StatusItemTarget {
    fn new(tx: UnboundedSender<StatusItemEvent>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(TargetIvars { tx });
        unsafe { msg_send![super(this), init] }
    }
}

/// Owns the menu bar item for the lifetime of the app.
///
/// Dropping it removes the item from the menu bar, so keep it alive.
pub struct StatusItem {
    item: Retained<NSStatusItem>,
    // Held so the target outlives the status item's unretained `target` pointer.
    _target: Retained<StatusItemTarget>,
    // The global mouse-down monitor; removed on drop.
    outside_monitor: Option<Retained<objc2::runtime::AnyObject>>,
}

impl StatusItem {
    /// Install the menu bar item. Returns it plus the click channel.
    ///
    /// `day_number` is today's day-of-month. It is not a title: the whole item
    /// is one template image of a calendar frame with the number drawn inside
    /// it, so the menu bar tints it like any system glyph.
    pub fn new(
        mtm: MainThreadMarker,
        day_number: u32,
    ) -> (Self, UnboundedReceiver<StatusItemEvent>) {
        Self::with_image(mtm, &menu_bar_icon::calendar_image(day_number), None)
    }

    /// Install a menu bar item that shows `image` and reports its clicks.
    ///
    /// `autosave_name` is how macOS remembers where the user dragged the item;
    /// the calendar item predates it and keeps the system's default name.
    pub fn with_image(
        mtm: MainThreadMarker,
        image: &NSImage,
        autosave_name: Option<&str>,
    ) -> (Self, UnboundedReceiver<StatusItemEvent>) {
        let (tx, rx) = mpsc::unbounded();
        let tx_outside = tx.clone();
        let target = StatusItemTarget::new(tx);

        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(NSVariableStatusItemLength);
        if let Some(name) = autosave_name {
            item.setAutosaveName(Some(&NSString::from_str(name)));
        }

        if let Some(button) = item.button(mtm) {
            unsafe {
                button.setTitle(&NSString::from_str(""));
                button.setImage(Some(image));
                button.setImagePosition(NSCellImagePosition::ImageOnly);

                let control: &NSControl = &button;
                control.setTarget(Some(&*target));
                control.setAction(Some(sel!(daybarStatusItemClicked:)));
            }
        }

        let outside_monitor = install_outside_click_monitor(mtm, item.clone(), tx_outside);

        (
            Self {
                item,
                _target: target,
                outside_monitor,
            },
            rx,
        )
    }

    /// Update the day number shown in the menu bar (call when the date rolls
    /// over). The glyph is regenerated, since the number is baked into it.
    pub fn set_day_number(&self, mtm: MainThreadMarker, day_number: u32) {
        if let Some(button) = self.item.button(mtm) {
            button.setImage(Some(&menu_bar_icon::calendar_image(day_number)));
        }
    }

    /// Write `text` beside the glyph, or go back to the glyph alone when it
    /// is empty. The text is a plain button title, so the menu bar draws it in
    /// its own font and colour.
    pub fn set_label(&self, mtm: MainThreadMarker, text: &str) {
        let Some(button) = self.item.button(mtm) else {
            return;
        };
        // A space of air between the glyph and the first letter.
        let title = if text.is_empty() {
            String::new()
        } else {
            format!(" {text}")
        };
        if button.title().to_string() == title {
            return;
        }
        button.setTitle(&NSString::from_str(&title));
        button.setImagePosition(if title.is_empty() {
            NSCellImagePosition::ImageOnly
        } else {
            NSCellImagePosition::ImageLeading
        });
    }

    /// Put the item in the menu bar, or take it out.
    pub fn set_visible(&self, visible: bool) {
        self.item.setVisible(visible);
    }

    /// The status item button's frame, in gpui screen coordinates.
    ///
    /// AppKit hands back a bottom-left-origin rect on the status bar's own
    /// window; gpui wants top-left-origin relative to the primary display, so
    /// we flip through the primary screen's height.
    pub fn screen_rect(&self, mtm: MainThreadMarker) -> Option<ScreenRect> {
        let button = self.item.button(mtm)?;
        let window = button.window()?;
        let frame: NSRect = window.frame();
        let flip_height = primary_screen_height(mtm)?;

        Some(ScreenRect {
            x: frame.origin.x as f32,
            // Top edge in flipped coords.
            y: (flip_height - (frame.origin.y + frame.size.height)) as f32,
            width: frame.size.width as f32,
            height: frame.size.height as f32,
        })
    }
}

/// A menu bar item that only informs: an image, and a menu of plain lines
/// under it. Used for the low-battery item, which is in the bar only while a
/// device is low, so it has no popover and nothing to click through to.
pub struct InfoItem {
    item: Retained<NSStatusItem>,
}

impl InfoItem {
    /// Create the item, hidden until [`InfoItem::show`] is called.
    pub fn new(mtm: MainThreadMarker, autosave_name: &str) -> Self {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        item.setAutosaveName(Some(&NSString::from_str(autosave_name)));
        if let Some(button) = item.button(mtm) {
            button.setTitle(&NSString::from_str(""));
            button.setImagePosition(NSCellImagePosition::ImageOnly);
        }
        item.setVisible(false);
        Self { item }
    }

    /// Show `image` in the menu bar, with `lines` in the menu under it.
    pub fn show(&self, mtm: MainThreadMarker, image: &NSImage, lines: &[String]) {
        if let Some(button) = self.item.button(mtm) {
            button.setImage(Some(image));
        }
        let menu = NSMenu::new(mtm);
        for line in lines {
            // No action: the lines are a readout, so AppKit draws them
            // disabled, which is also how the system's own battery menu
            // presents its levels.
            let entry = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &NSString::from_str(line),
                    None,
                    &NSString::from_str(""),
                )
            };
            menu.addItem(&entry);
        }
        self.item.setMenu(Some(&menu));
        self.item.setVisible(true);
    }

    /// Take the item out of the menu bar.
    pub fn hide(&self) {
        self.item.setVisible(false);
    }
}

struct ActionIvars {
    run: Box<dyn Fn(isize)>,
}

define_class!(
    // The target of a control or a menu row that should run a Rust closure.
    // The closure is handed the sender's `tag`, which is how one target
    // serves every row of a menu.
    #[unsafe(super(NSObject))]
    #[name = "DaybarActionTarget"]
    #[ivars = ActionIvars]
    struct ActionTarget;

    unsafe impl NSObjectProtocol for ActionTarget {}

    impl ActionTarget {
        #[unsafe(method(daybarAction:))]
        fn fire(&self, sender: *mut AnyObject) {
            // Both senders used here, NSMenuItem and NSControl, have a tag.
            let tag: isize = match unsafe { sender.as_ref() } {
                Some(sender) => unsafe { msg_send![sender, tag] },
                None => 0,
            };
            (self.ivars().run)(tag);
        }
    }
);

impl ActionTarget {
    fn new(run: impl Fn(isize) + 'static) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ActionIvars { run: Box::new(run) });
        unsafe { msg_send![super(this), init] }
    }
}

/// A menu bar item that is only there while it has something to say, and
/// does one thing when clicked. Used for Slack: in the bar while messages are
/// waiting, and a click brings Slack forward.
pub struct ActionItem {
    item: Retained<NSStatusItem>,
    // Held so the target outlives the button's unretained `target` pointer.
    _target: Retained<ActionTarget>,
    // The menu and its target, while the item has one.
    menu: std::cell::RefCell<Option<(Retained<NSMenu>, Retained<ActionTarget>)>>,
}

impl ActionItem {
    /// Create the item, hidden until [`ActionItem::show`] is called.
    pub fn new(mtm: MainThreadMarker, autosave_name: &str, on_click: impl Fn() + 'static) -> Self {
        let target = ActionTarget::new(move |_| on_click());
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        item.setAutosaveName(Some(&NSString::from_str(autosave_name)));
        if let Some(button) = item.button(mtm) {
            unsafe {
                button.setTitle(&NSString::from_str(""));
                button.setImagePosition(NSCellImagePosition::ImageOnly);
                let control: &NSControl = &button;
                control.setTarget(Some(&*target));
                control.setAction(Some(sel!(daybarAction:)));
            }
        }
        item.setVisible(false);
        Self {
            item,
            _target: target,
            menu: std::cell::RefCell::new(None),
        }
    }

    /// Show `image` in the menu bar, with `tooltip` on hover.
    pub fn show(&self, mtm: MainThreadMarker, image: &NSImage, tooltip: &str) {
        if let Some(button) = self.item.button(mtm) {
            button.setImage(Some(image));
            button.setToolTip(Some(&NSString::from_str(tooltip)));
        }
        self.item.setVisible(true);
    }

    /// Take the item out of the menu bar.
    pub fn hide(&self) {
        self.item.setVisible(false);
    }

    /// Give the item a menu, which a click then opens instead of running the
    /// item's own action. Laid out as [`ListItem::set_rows`] describes.
    pub fn set_menu(
        &self,
        mtm: MainThreadMarker,
        heading: &str,
        rows: &[ListRow],
        empty: &str,
        extra: &[&str],
        on_pick: impl Fn(usize) + 'static,
    ) {
        let target = ActionTarget::new(move |tag| on_pick(tag.max(0) as usize));
        // Refill the menu the item already has, so one that is open changes
        // under the pointer instead of going stale.
        let menu = match self.menu.borrow_mut().take() {
            Some((menu, _)) => {
                menu.removeAllItems();
                menu
            }
            None => NSMenu::new(mtm),
        };
        fill_list_menu(mtm, &menu, heading, rows, empty, extra, &target);
        self.item.setMenu(Some(&menu));
        *self.menu.borrow_mut() = Some((menu, target));
    }

    /// Take the menu away again, so a click runs the item's own action.
    pub fn clear_menu(&self) {
        if self.menu.borrow_mut().take().is_some() {
            self.item.setMenu(None);
        }
    }
}

/// One clickable row of a [`ListItem`]'s menu.
pub struct ListRow {
    pub title: String,
    /// Shown at the right edge in the secondary colour; may be empty.
    pub detail: String,
    /// A second, smaller line under the title; may be empty.
    pub subtitle: String,
    pub image: Option<Retained<NSImage>>,
}

/// The widest a row's title is drawn before it is cut, and where the detail
/// column's right edge sits, in points.
const LIST_TITLE_MAX: f64 = 262.0;
const LIST_DETAIL_EDGE: f64 = 318.0;

/// A menu bar item whose menu is a list of things to open. Used for the
/// recent Google Docs.
pub struct ListItem {
    item: Retained<NSStatusItem>,
    // The current menu's target; replaced with the menu.
    target: std::cell::RefCell<Option<Retained<ActionTarget>>>,
}

impl ListItem {
    pub fn new(mtm: MainThreadMarker, image: &NSImage, autosave_name: &str) -> Self {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        item.setAutosaveName(Some(&NSString::from_str(autosave_name)));
        if let Some(button) = item.button(mtm) {
            button.setTitle(&NSString::from_str(""));
            button.setImage(Some(image));
            button.setImagePosition(NSCellImagePosition::ImageOnly);
        }
        Self {
            item,
            target: std::cell::RefCell::new(None),
        }
    }

    /// Put the item in the menu bar, or take it out.
    pub fn set_visible(&self, visible: bool) {
        self.item.setVisible(visible);
    }

    /// Replace the menu: a heading, `rows`, then `extra` under a separator.
    /// `empty` is shown in place of the rows when there are none. `on_pick`
    /// gets the index of the row clicked, `extra` counting on from `rows`.
    pub fn set_rows(
        &self,
        mtm: MainThreadMarker,
        heading: &str,
        rows: &[ListRow],
        empty: &str,
        extra: &[&str],
        on_pick: impl Fn(usize) + 'static,
    ) {
        let target = ActionTarget::new(move |tag| on_pick(tag.max(0) as usize));
        let menu = NSMenu::new(mtm);
        fill_list_menu(mtm, &menu, heading, rows, empty, extra, &target);
        self.item.setMenu(Some(&menu));
        // Menu rows do not retain their target; keep it for as long as the menu.
        *self.target.borrow_mut() = Some(target);
    }
}

/// Add a list's rows to `menu`. They report to `target` with their index as
/// tag.
fn fill_list_menu(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    heading: &str,
    rows: &[ListRow],
    empty: &str,
    extra: &[&str],
    target: &ActionTarget,
) {
    let plain = |title: &str| unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(title),
            None,
            &NSString::from_str(""),
        )
    };
    let wire = |entry: &NSMenuItem, index: usize| unsafe {
        entry.setTarget(Some(target));
        entry.setAction(Some(sel!(daybarAction:)));
        entry.setTag(index as isize);
    };

    menu.addItem(&NSMenuItem::sectionHeaderWithTitle(
        &NSString::from_str(heading),
        mtm,
    ));
    if rows.is_empty() {
        // No action, so AppKit draws it disabled: a readout, not a row.
        menu.addItem(&plain(empty));
    }
    for (index, row) in rows.iter().enumerate() {
        let entry = plain(&row.title);
        entry.setAttributedTitle(Some(&row_title(&row.title, &row.detail)));
        if !row.subtitle.is_empty() {
            entry.setSubtitle(Some(&NSString::from_str(&row.subtitle)));
        }
        entry.setImage(row.image.as_deref());
        wire(&entry, index);
        menu.addItem(&entry);
    }
    if !extra.is_empty() {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    for (offset, title) in extra.iter().enumerate() {
        let entry = plain(title);
        wire(&entry, rows.len() + offset);
        menu.addItem(&entry);
    }
}

/// A row's title with its detail right-aligned in a column of its own, the
/// way a menu shows a keyboard shortcut. A long title is cut with an ellipsis
/// so it never runs into that column.
fn row_title(title: &str, detail: &str) -> Retained<NSAttributedString> {
    let font = NSFont::menuFontOfSize(0.0);
    let style = NSMutableParagraphStyle::new();
    let tab = unsafe {
        NSTextTab::initWithTextAlignment_location_options(
            NSTextTab::alloc(),
            NSTextAlignment::Right,
            LIST_DETAIL_EDGE,
            &NSDictionary::new(),
        )
    };
    style.setTabStops(Some(&NSArray::from_retained_slice(&[tab])));

    let styled = |text: &str, color: &NSColor| unsafe {
        let attrs = NSDictionary::from_slices(
            &[
                NSFontAttributeName,
                NSForegroundColorAttributeName,
                NSParagraphStyleAttributeName,
            ],
            &[&*font as &AnyObject, color, &*style],
        );
        // Safety: a font, a colour and a paragraph style are the documented
        // types for those keys.
        NSAttributedString::new_with_attributes(&NSString::from_str(text), &attrs)
    };

    let label = NSColor::labelColor();
    let mut shown = title.to_string();
    while shown.chars().count() > 1 && styled(&shown, &label).size().width > LIST_TITLE_MAX {
        // Drop the ellipsis and one more character, then put the ellipsis back.
        let keep = shown.trim_end_matches('\u{2026}').chars().count() - 1;
        shown = shown
            .chars()
            .take(keep)
            .collect::<String>()
            .trim_end()
            .to_string();
        shown.push('\u{2026}');
    }

    let line = NSMutableAttributedString::from_attributed_nsstring(&styled(&shown, &label));
    if !detail.is_empty() {
        line.appendAttributedString(&styled(
            &format!("\t{detail}"),
            &NSColor::secondaryLabelColor(),
        ));
    }
    Retained::into_super(line)
}

/// Height of the primary screen (the one whose origin is 0,0), used as the
/// reference for flipping AppKit's y axis.
fn primary_screen_height(mtm: MainThreadMarker) -> Option<f64> {
    let screens = NSScreen::screens(mtm);
    let mut fallback: Option<f64> = None;
    for screen in screens.iter() {
        let frame = screen.frame();
        if fallback.is_none() {
            fallback = Some(frame.size.height);
        }
        if frame.origin == NSPoint::new(0.0, 0.0) {
            return Some(frame.size.height);
        }
    }
    fallback
}

/// Run as a menu bar accessory: no Dock icon, no menu bar menus, never the
/// active app.
pub fn set_accessory_activation_policy(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        if let Some(monitor) = self.outside_monitor.take() {
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
    }
}

/// Watch for mouse-downs in other applications so the popover can dismiss.
fn install_outside_click_monitor(
    mtm: MainThreadMarker,
    item: Retained<NSStatusItem>,
    tx: UnboundedSender<StatusItemEvent>,
) -> Option<Retained<objc2::runtime::AnyObject>> {
    let mask =
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
    let handler = RcBlock::new(move |_event: core::ptr::NonNull<NSEvent>| {
        if pointer_over_item(mtm, &item) {
            return;
        }
        let _ = tx.unbounded_send(StatusItemEvent::ClickedOutside);
    });
    let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &handler);
    if monitor.is_none() {
        eprintln!("daybar: global mouse monitor unavailable; outside clicks will not dismiss");
    }
    monitor
}

/// Whether the pointer is over the status item. The menu bar on macOS 27
/// draws status items in another process (MenuBarAgent), so a click on our
/// own item reaches the global monitor as a click in another app; left in,
/// it closes the popover on mouse-down and the item's action reopens it on
/// mouse-up.
fn pointer_over_item(mtm: MainThreadMarker, item: &NSStatusItem) -> bool {
    let Some(frame) = item.button(mtm).and_then(|b| b.window()).map(|w| w.frame()) else {
        return false;
    };
    let p = NSEvent::mouseLocation();
    p.x >= frame.origin.x
        && p.x <= frame.origin.x + frame.size.width
        && p.y >= frame.origin.y
        && p.y <= frame.origin.y + frame.size.height
}
