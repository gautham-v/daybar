//! gpui views for the popover.
//!
//! `popover.rs` is the root view and owns the state (selected day, Day/Week
//! mode, the loaded events); the other modules are leaf views it composes.
//! `clocks_popover.rs` is the root view of the separate world clocks panel.
//! All colors and sizes come from [`theme`] — no literals in the views.

pub mod clocks_popover;
pub mod day_list;
pub mod icons;
pub mod month_grid;
pub mod popover;
pub mod theme;
pub mod week_list;

/// A view shown in a menu bar popover window. `main.rs` sizes the window to
/// this, and resizes it whenever the view changes.
pub trait PopoverView: gpui::Render + gpui::Focusable + Sized + 'static {
    /// The size the window should have for the view's current content.
    fn panel_size(&self) -> gpui::Size<gpui::Pixels>;
}
