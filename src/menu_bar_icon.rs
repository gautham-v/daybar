//! The menu bar glyph: a small calendar frame with today's day number inside.
//!
//! Drawn at runtime with Core Graphics rather than shipped as an asset, because
//! the number changes at midnight and a template image has to be regenerated to
//! change. The image is marked `isTemplate`, so AppKit throws away the colours
//! and keeps only the alpha — it then tints the glyph for the current menu bar
//! appearance (dark, light, and the "reduce transparency" variants) for free.
//! Everything below therefore draws in opaque black on a clear background.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSColor, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSImage, NSKernAttributeName,
};
use objc2_core_graphics::{CGContext, CGLineCap, CGLineJoin};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString,
};

use crate::battery::Kind;
use crate::docs;
use crate::slack::Mark;

/// Glyph box, in points. Matched to the optical size of the system glyphs
/// (Wi-Fi, globe, battery) rather than to the menu bar's full 22pt height.
pub const WIDTH: f64 = 20.0;
pub const HEIGHT: f64 = 15.0;

/// The calendar frame: a plain rounded-rect outline. No header band — at this
/// size it read as a smudge and crowded the number.
const STROKE: f64 = 1.1;
const RADIUS: f64 = 3.5;
/// The day number.
const FONT_SIZE: f64 = 10.0;
const KERN: f64 = -0.4;

/// A template [`NSImage`] of the calendar frame with `day` drawn inside it.
pub fn calendar_image(day: u32) -> Retained<NSImage> {
    let label = day_label(day);
    let handler = RcBlock::new(move |_dirty: NSRect| -> Bool {
        draw(&label);
        Bool::YES
    });
    let image =
        NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(WIDTH, HEIGHT), false, &handler);
    image.setTemplate(true);
    image
}

/// What goes inside the frame. Days are 1..=31, so this is always one or two
/// digits; anything out of range is clamped rather than drawn as an overflow.
pub fn day_label(day: u32) -> String {
    day.clamp(1, 31).to_string()
}

/// Vertical centre the number is optically aligned to, in the image's own
/// bottom-left-origin coordinates: the middle of the frame.
pub fn number_center_y() -> f64 {
    HEIGHT / 2.0
}

/// Draw into whatever context AppKit has made current for the drawing handler.
fn draw(label: &str) {
    let Some(ctx) = NSGraphicsContext::currentContext() else {
        return;
    };
    let cg = ctx.CGContext();
    let cg = Some(&*cg);

    CGContext::set_should_antialias(cg, true);
    CGContext::set_line_width(cg, STROKE);
    CGContext::set_line_cap(cg, CGLineCap::Round);
    CGContext::set_line_join(cg, CGLineJoin::Round);
    CGContext::set_gray_stroke_color(cg, 0.0, 1.0);
    CGContext::set_gray_fill_color(cg, 0.0, 1.0);

    // The frame, inset by half the stroke so the outline lands inside the box.
    let h = STROKE / 2.0;
    let (left, right) = (h, WIDTH - h);
    let (bottom, top) = (h, HEIGHT - h);
    rounded_rect(cg, left, bottom, right, top, RADIUS);
    CGContext::stroke_path(cg);

    draw_number(label);
}

/// A rounded rectangle from its edges, as a closed path.
fn rounded_rect(cg: Option<&CGContext>, left: f64, bottom: f64, right: f64, top: f64, r: f64) {
    CGContext::begin_path(cg);
    CGContext::move_to_point(cg, left + r, bottom);
    CGContext::add_arc_to_point(cg, right, bottom, right, top, r);
    CGContext::add_arc_to_point(cg, right, top, left, top, r);
    CGContext::add_arc_to_point(cg, left, top, left, bottom, r);
    CGContext::add_arc_to_point(cg, left, bottom, right, bottom, r);
    CGContext::close_path(cg);
}

/// The day number, centred in the frame.
fn draw_number(label: &str) {
    let font =
        unsafe { NSFont::systemFontOfSize_weight(FONT_SIZE, objc2_app_kit::NSFontWeightSemibold) };
    let black = NSColor::blackColor();
    let kern = NSNumber::new_f64(KERN);
    let attrs = unsafe {
        NSDictionary::from_slices(
            &[
                NSFontAttributeName,
                NSForegroundColorAttributeName,
                NSKernAttributeName,
            ],
            &[&*font as &objc2::runtime::AnyObject, &*black, &*kern],
        )
    };
    // Safety: the three attributes are the documented types for those keys.
    let string =
        unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(label), &attrs) };
    let size = string.size();

    // The trailing kern is applied after the last glyph too, so take it back
    // out before centring or the number sits a hair left of centre.
    let width = size.width - KERN;
    let x = (WIDTH - width) / 2.0;
    // Optical centring, not box centring: digits have no descender, so the
    // line box sits low. Put the baseline half a cap-height below the middle
    // and let `drawAtPoint`'s descender offset do the rest.
    let baseline = number_center_y() - font.capHeight() / 2.0;
    string.drawAtPoint(NSPoint::new(x, baseline + font.descender()));
}

// ── World clocks: a globe ────────────────────────────────────────────────────

/// The globe is a 14pt square. A circle fills its whole box, so at 16pt it
/// stood taller than the calendar box (15pt) and every other item beside it.
pub const GLOBE_SIZE: f64 = 14.0;

/// A template [`NSImage`] of a globe: a circle, one meridian and the equator.
pub fn globe_image() -> Retained<NSImage> {
    let handler = RcBlock::new(move |_dirty: NSRect| -> Bool {
        draw_globe();
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(GLOBE_SIZE, GLOBE_SIZE),
        false,
        &handler,
    );
    image.setTemplate(true);
    image
}

fn draw_globe() {
    let Some(ctx) = NSGraphicsContext::currentContext() else {
        return;
    };
    let cg = ctx.CGContext();
    let cg = Some(&*cg);
    CGContext::set_should_antialias(cg, true);
    CGContext::set_line_width(cg, STROKE);
    CGContext::set_line_cap(cg, CGLineCap::Round);
    CGContext::set_gray_stroke_color(cg, 0.0, 1.0);

    let h = STROKE / 2.0;
    let d = GLOBE_SIZE - STROKE;
    CGContext::stroke_ellipse_in_rect(cg, NSRect::new(NSPoint::new(h, h), NSSize::new(d, d)));
    // The meridian: an ellipse a little under half as wide as the globe.
    let w = d * 0.44;
    CGContext::stroke_ellipse_in_rect(
        cg,
        NSRect::new(NSPoint::new((GLOBE_SIZE - w) / 2.0, h), NSSize::new(w, d)),
    );
    CGContext::begin_path(cg);
    CGContext::move_to_point(cg, h, GLOBE_SIZE / 2.0);
    CGContext::add_line_to_point(cg, GLOBE_SIZE - h, GLOBE_SIZE / 2.0);
    CGContext::stroke_path(cg);
}

// ── Low battery: a device glyph and its level, in red ────────────────────────

/// Height of the low-battery image; the glyphs are drawn in a box this tall.
pub const LOW_HEIGHT: f64 = 16.0;
/// Space between a glyph and its percentage, and between two devices.
const LOW_GLYPH_GAP: f64 = 3.0;
const LOW_DEVICE_GAP: f64 = 8.0;
const LOW_STROKE: f64 = 1.2;

/// `"15%"`.
pub fn percent_label(percent: u8) -> String {
    format!("{}%", percent.min(100))
}

/// How wide a device's glyph is drawn, in points.
pub fn glyph_width(kind: Kind) -> f64 {
    match kind {
        Kind::Mouse => 9.0,
        Kind::Headphones => 14.0,
        Kind::Mac | Kind::Keyboard | Kind::Trackpad | Kind::Other => 16.0,
    }
}

/// An image of each low device's glyph followed by its level, drawn in the
/// system red. Not a template: a template image would lose the red, and the
/// colour is the point. `None` when there is nothing to show.
pub fn low_battery_image(devices: &[(Kind, u8)]) -> Option<Retained<NSImage>> {
    if devices.is_empty() {
        return None;
    }
    let font = NSFont::menuBarFontOfSize(0.0);
    let red = NSColor::systemRedColor();
    let labels: Vec<Retained<NSAttributedString>> = devices
        .iter()
        .map(|(_, percent)| {
            let attrs = unsafe {
                NSDictionary::from_slices(
                    &[NSFontAttributeName, NSForegroundColorAttributeName],
                    &[&*font as &objc2::runtime::AnyObject, &*red],
                )
            };
            // Safety: a font and a colour are the documented types for those keys.
            unsafe {
                NSAttributedString::new_with_attributes(
                    &NSString::from_str(&percent_label(*percent)),
                    &attrs,
                )
            }
        })
        .collect();

    // Lay the row out once, here, so the drawing handler only has to draw.
    let mut x = 0.0;
    let mut placed: Vec<(Kind, f64, Retained<NSAttributedString>, f64)> = Vec::new();
    for ((kind, _), label) in devices.iter().zip(labels) {
        if !placed.is_empty() {
            x += LOW_DEVICE_GAP;
        }
        let glyph_x = x;
        x += glyph_width(*kind) + LOW_GLYPH_GAP;
        let text_x = x;
        x += label.size().width.ceil();
        placed.push((*kind, glyph_x, label, text_x));
    }
    let width = x;

    let handler = RcBlock::new(move |_dirty: NSRect| -> Bool {
        let Some(ctx) = NSGraphicsContext::currentContext() else {
            return Bool::NO;
        };
        let cg = ctx.CGContext();
        let cg = Some(&*cg);
        CGContext::set_should_antialias(cg, true);
        CGContext::set_line_width(cg, LOW_STROKE);
        CGContext::set_line_cap(cg, CGLineCap::Round);
        CGContext::set_line_join(cg, CGLineJoin::Round);
        // Sets both the stroke and the fill colour of the current context.
        NSColor::systemRedColor().set();
        for (kind, glyph_x, label, text_x) in &placed {
            draw_device(cg, *kind, *glyph_x);
            let y = (LOW_HEIGHT - label.size().height) / 2.0;
            label.drawAtPoint(NSPoint::new(*text_x, y));
        }
        Bool::YES
    });
    Some(NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(width, LOW_HEIGHT),
        false,
        &handler,
    ))
}

/// One device glyph with its left edge at `x`, in the 16pt-tall box.
fn draw_device(cg: Option<&CGContext>, kind: Kind, x: f64) {
    let line = |x1: f64, y1: f64, x2: f64, y2: f64| {
        CGContext::begin_path(cg);
        CGContext::move_to_point(cg, x + x1, y1);
        CGContext::add_line_to_point(cg, x + x2, y2);
        CGContext::stroke_path(cg);
    };
    let outline = |left: f64, bottom: f64, right: f64, top: f64, r: f64| {
        rounded_rect(cg, x + left, bottom, x + right, top, r);
        CGContext::stroke_path(cg);
    };
    match kind {
        // A screen on a base.
        Kind::Mac => {
            outline(2.6, 5.4, 13.4, 13.0, 1.2);
            line(0.8, 3.3, 15.2, 3.3);
        }
        // A slab with two rows of keys.
        Kind::Keyboard => {
            outline(0.7, 3.8, 15.3, 12.2, 2.0);
            for key in [3.6, 6.2, 8.8, 11.4] {
                line(key, 9.5, key + 0.9, 9.5);
            }
            line(3.6, 6.6, 4.5, 6.6);
            line(6.2, 6.6, 9.8, 6.6);
            line(11.4, 6.6, 12.3, 6.6);
        }
        // A pill with a scroll wheel.
        Kind::Mouse => {
            outline(1.0, 2.2, 8.0, 13.8, 3.5);
            line(4.5, 9.6, 4.5, 11.6);
        }
        // A slab with a click line.
        Kind::Trackpad => {
            outline(0.8, 3.2, 15.2, 12.8, 2.2);
            line(3.2, 6.2, 12.8, 6.2);
        }
        // A band over two cups.
        Kind::Headphones => {
            CGContext::begin_path(cg);
            CGContext::move_to_point(cg, x + 2.2, 7.6);
            CGContext::add_arc_to_point(cg, x + 2.2, 13.4, x + 7.0, 13.4, 4.8);
            CGContext::add_arc_to_point(cg, x + 11.8, 13.4, x + 11.8, 7.6, 4.8);
            CGContext::add_line_to_point(cg, x + 11.8, 7.6);
            CGContext::stroke_path(cg);
            outline(0.8, 2.6, 3.6, 7.8, 1.3);
            outline(10.4, 2.6, 13.2, 7.8, 1.3);
        }
        // A battery.
        Kind::Other => {
            outline(0.8, 4.6, 13.4, 11.4, 2.0);
            line(15.2, 6.8, 15.2, 9.2);
        }
    }
}

// ── Slack: a hash with a red dot ─────────────────────────────────────────────

/// The Slack item is a 17pt square: a 14pt hash with room for the dot to
/// overhang its top-right corner.
pub const SLACK_SIZE: f64 = 17.0;
const DOT_DIAMETER: f64 = 6.5;

/// A hash sign with a mark on its corner, for direct messages and mentions
/// waiting in Slack: a red dot, a ring while a reply is being drafted, a
/// pencil once drafts are ready. Not a template, because the mark has to keep
/// its colour; the hash is drawn in the label colour, which AppKit resolves
/// for the menu bar's appearance each time the image is drawn.
pub fn slack_image(mark: Mark) -> Retained<NSImage> {
    let handler = RcBlock::new(move |_dirty: NSRect| -> Bool {
        let Some(ctx) = NSGraphicsContext::currentContext() else {
            return Bool::NO;
        };
        let cg = ctx.CGContext();
        let cg = Some(&*cg);
        CGContext::set_should_antialias(cg, true);
        CGContext::set_line_width(cg, 1.3);
        CGContext::set_line_cap(cg, CGLineCap::Round);
        NSColor::labelColor().set();
        let line = |x1: f64, y1: f64, x2: f64, y2: f64| {
            CGContext::begin_path(cg);
            CGContext::move_to_point(cg, x1, y1);
            CGContext::add_line_to_point(cg, x2, y2);
            CGContext::stroke_path(cg);
        };
        // Two leaning uprights and two bars, in a 14pt box at the bottom left.
        line(4.4, 1.2, 5.8, 13.0);
        line(9.2, 1.2, 10.6, 13.0);
        line(1.6, 4.8, 12.6, 4.8);
        line(2.4, 9.4, 13.4, 9.4);

        let d = DOT_DIAMETER;
        let corner = SLACK_SIZE - d;
        match mark {
            Mark::Dot => {
                NSColor::systemRedColor().set();
                CGContext::fill_ellipse_in_rect(
                    cg,
                    NSRect::new(NSPoint::new(corner, corner), NSSize::new(d, d)),
                );
            }
            Mark::Working => {
                // The same dot, hollow: something is being written.
                let stroke = 1.4;
                NSColor::systemRedColor().set();
                CGContext::set_line_width(cg, stroke);
                CGContext::stroke_ellipse_in_rect(
                    cg,
                    NSRect::new(
                        NSPoint::new(corner + stroke / 2.0, corner + stroke / 2.0),
                        NSSize::new(d - stroke, d - stroke),
                    ),
                );
            }
            Mark::Ready => {
                // A pencil, point down and to the left, a little larger than
                // the dot so its shape survives at this size.
                let s = 0.85;
                let origin = SLACK_SIZE - 10.0 * s;
                let at = |x: f64, y: f64| (origin + x * s, origin + y * s);
                NSColor::systemBlueColor().set();
                CGContext::begin_path(cg);
                let (x, y) = at(1.2, 1.2);
                CGContext::move_to_point(cg, x, y);
                for (px, py) in [(1.9, 3.8), (6.6, 8.5), (8.5, 6.6), (3.8, 1.9)] {
                    let (x, y) = at(px, py);
                    CGContext::add_line_to_point(cg, x, y);
                }
                CGContext::close_path(cg);
                CGContext::fill_path(cg);
            }
        }
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(SLACK_SIZE, SLACK_SIZE),
        false,
        &handler,
    )
}

// ── Recent Google Docs: a page ───────────────────────────────────────────────

/// The page is drawn in a 13 by 16 box and scaled down to this height, which
/// is about what the calendar box and the globe measure in the menu bar. At
/// the full 16 a filled shape looked bigger than its outlined neighbours.
pub const PAGE_HEIGHT: f64 = 13.5;
const PAGE_DRAWN: (f64, f64) = (13.0, 16.0);
const PAGE_SCALE: f64 = PAGE_HEIGHT / PAGE_DRAWN.1;
pub const PAGE_WIDTH: f64 = PAGE_DRAWN.0 * PAGE_SCALE;

/// A template [`NSImage`] of a page: filled, with round corners, the top
/// right corner folded over, and two lines of text cut out of it, the second
/// shorter. The shape of the Google Docs icon, without its colour.
pub fn docs_image() -> Retained<NSImage> {
    let handler = RcBlock::new(move |_dirty: NSRect| -> Bool {
        let Some(ctx) = NSGraphicsContext::currentContext() else {
            return Bool::NO;
        };
        let cg = ctx.CGContext();
        let cg = Some(&*cg);
        CGContext::set_should_antialias(cg, true);
        CGContext::set_gray_fill_color(cg, 0.0, 1.0);

        CGContext::scale_ctm(cg, PAGE_SCALE, PAGE_SCALE);
        let (w, h) = PAGE_DRAWN;
        let corner = 2.4;
        let fold = 4.4;
        // Half the gap between the page and its folded corner.
        let seam = 0.45;

        // The page, with a square notch where the corner folds over. The
        // lines are subpaths of the same shape and the fill is even-odd, so
        // they come out as holes. (Clearing them afterwards would also clear
        // whatever the image is drawn onto.)
        CGContext::begin_path(cg);
        CGContext::move_to_point(cg, corner, 0.0);
        CGContext::add_arc_to_point(cg, 0.0, 0.0, 0.0, h, corner);
        CGContext::add_arc_to_point(cg, 0.0, h, w, h, corner);
        CGContext::add_line_to_point(cg, w - fold - seam, h);
        CGContext::add_line_to_point(cg, w - fold - seam, h - fold - seam);
        CGContext::add_line_to_point(cg, w, h - fold - seam);
        CGContext::add_arc_to_point(cg, w, 0.0, 0.0, 0.0, corner);
        CGContext::close_path(cg);
        let half = 0.75;
        for (y, right) in [(7.6, w - 2.65), (4.5, w - 5.05)] {
            let (left, bottom, top) = (2.65, y - half, y + half);
            CGContext::move_to_point(cg, left + half, bottom);
            CGContext::add_arc_to_point(cg, right, bottom, right, top, half);
            CGContext::add_arc_to_point(cg, right, top, left, top, half);
            CGContext::add_arc_to_point(cg, left, top, left, bottom, half);
            CGContext::add_arc_to_point(cg, left, bottom, right, bottom, half);
            CGContext::close_path(cg);
        }
        CGContext::eo_fill_path(cg);

        // The folded corner: a triangle inside the notch.
        CGContext::begin_path(cg);
        CGContext::move_to_point(cg, w - fold + seam, h - fold + seam);
        CGContext::add_line_to_point(cg, w - fold + seam, h - seam);
        CGContext::add_line_to_point(cg, w - seam, h - fold + seam);
        CGContext::close_path(cg);
        CGContext::fill_path(cg);
        Bool::YES
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(
        NSSize::new(PAGE_WIDTH, PAGE_HEIGHT),
        false,
        &handler,
    );
    image.setTemplate(true);
    image
}

/// The colour Google gives each editor, as sRGB bytes: blue for a document,
/// green for a sheet, yellow for slides, purple for a form.
pub fn doc_kind_color(kind: docs::Kind) -> (u8, u8, u8) {
    match kind {
        docs::Kind::Document => (0x42, 0x85, 0xf4),
        docs::Kind::Sheet => (0x0f, 0x9d, 0x58),
        docs::Kind::Slides => (0xf4, 0xb4, 0x00),
        docs::Kind::Form => (0x67, 0x3a, 0xb7),
    }
}

/// The small page beside a row in the recent-documents menu, filled in the
/// editor's colour so a sheet can be told from a document at a glance.
pub fn doc_row_image(kind: docs::Kind) -> Retained<NSImage> {
    let (r, g, b) = doc_kind_color(kind);
    let (w, h) = (11.0, 14.0);
    let handler = RcBlock::new(move |_dirty: NSRect| -> Bool {
        let Some(ctx) = NSGraphicsContext::currentContext() else {
            return Bool::NO;
        };
        let cg = ctx.CGContext();
        let cg = Some(&*cg);
        CGContext::set_should_antialias(cg, true);
        let channel = |v: u8| f64::from(v) / 255.0;
        NSColor::colorWithSRGBRed_green_blue_alpha(channel(r), channel(g), channel(b), 1.0).set();
        rounded_rect(cg, 0.0, 0.0, w, h, 2.2);
        CGContext::fill_path(cg);
        // Three white lines of text.
        CGContext::set_gray_stroke_color(cg, 1.0, 1.0);
        CGContext::set_line_width(cg, 1.0);
        CGContext::set_line_cap(cg, CGLineCap::Round);
        for (y, end) in [(9.6, w - 2.8), (6.9, w - 2.8), (4.2, w - 5.0)] {
            CGContext::begin_path(cg);
            CGContext::move_to_point(cg, 2.8, y);
            CGContext::add_line_to_point(cg, end, y);
            CGContext::stroke_path(cg);
        }
        Bool::YES
    });
    NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(w, h), false, &handler)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_editor_has_its_own_row_colour() {
        let kinds = [
            docs::Kind::Document,
            docs::Kind::Sheet,
            docs::Kind::Slides,
            docs::Kind::Form,
        ];
        for (i, a) in kinds.iter().enumerate() {
            for b in &kinds[i + 1..] {
                assert_ne!(doc_kind_color(*a), doc_kind_color(*b));
            }
        }
    }

    #[test]
    fn low_battery_labels_are_whole_percentages() {
        assert_eq!(percent_label(15), "15%");
        assert_eq!(percent_label(0), "0%");
        assert_eq!(percent_label(250), "100%");
    }

    #[test]
    fn every_device_glyph_fits_the_menu_bar_box() {
        for kind in [
            Kind::Mac,
            Kind::Keyboard,
            Kind::Mouse,
            Kind::Trackpad,
            Kind::Headphones,
            Kind::Other,
        ] {
            assert!(glyph_width(kind) <= LOW_HEIGHT);
        }
    }

    #[test]
    fn day_labels_are_one_or_two_digits() {
        assert_eq!(day_label(1), "1");
        assert_eq!(day_label(31), "31");
    }

    #[test]
    fn out_of_range_days_are_clamped_rather_than_overflowing_the_frame() {
        assert_eq!(day_label(0), "1");
        assert_eq!(day_label(99), "31");
    }

    #[test]
    fn the_number_is_centred_on_the_frame() {
        assert_eq!(number_center_y(), HEIGHT / 2.0);
    }
}
