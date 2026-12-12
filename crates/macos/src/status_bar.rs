use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBezierPath, NSCellImagePosition, NSColor, NSImage, NSImageScaling, NSScreen,
    NSSquareStatusItemLength, NSStatusBar, NSStatusItem,
};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use tokio::sync::mpsc;

/// Logical canvas size in points for the monochrome macOS template menu bar icon.
/// Tiles span 1.5..16.5pt (15×15pt optical square), aligned to whole pixels on 2x Retina.
const STATUS_BAR_ICON_SIZE_PT: f64 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatusBarAnchor {
    /// Center X in GPUI top-left display coordinates.
    pub center_x: f64,
    /// Bottom Y of the menu bar item in GPUI top-left display coordinates.
    pub bottom_y: f64,
    /// Display bounds width/height for clamping.
    pub screen_width: f64,
    pub screen_height: f64,
}

struct TargetIvars {
    tx: mpsc::UnboundedSender<StatusBarAnchor>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "FleetNextStatusBarTarget"]
    #[ivars = TargetIvars]
    struct StatusBarTarget;

    unsafe impl NSObjectProtocol for StatusBarTarget {}

    impl StatusBarTarget {
        #[unsafe(method(onStatusItemClick:))]
        fn on_status_item_click(&self, sender: Option<&AnyObject>) {
            let anchor = anchor_from_sender(sender);
            let _ = self.ivars().tx.send(anchor);
        }
    }
);

impl StatusBarTarget {
    fn new(mtm: MainThreadMarker, tx: mpsc::UnboundedSender<StatusBarAnchor>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TargetIvars { tx });
        unsafe { msg_send![super(this), init] }
    }
}

fn anchor_from_sender(sender: Option<&AnyObject>) -> StatusBarAnchor {
    let mut anchor = StatusBarAnchor {
        center_x: 1100.0,
        bottom_y: 30.0,
        screen_width: 1440.0,
        screen_height: 900.0,
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return anchor;
    };
    let Some(primary_screen) = NSScreen::screens(mtm).firstObject() else {
        return anchor;
    };
    let primary_frame = primary_screen.frame();
    anchor.screen_width = primary_frame.size.width;
    anchor.screen_height = primary_frame.size.height;

    if let Some(btn) = sender {
        unsafe {
            let window: Option<Retained<objc2_app_kit::NSWindow>> = msg_send![btn, window];
            if let Some(win) = window {
                let win_frame = win.frame();
                anchor.center_x = win_frame.origin.x + win_frame.size.width / 2.0;
                anchor.bottom_y = primary_frame.size.height - win_frame.origin.y + 4.0;
                if let Some(screen) = win.screen() {
                    let sf = screen.frame();
                    anchor.screen_width = sf.origin.x + sf.size.width;
                    anchor.screen_height = sf.size.height;
                }
            }
        }
    }
    anchor
}

/// Draws the monochrome 4-tile Fleet mark as a resolution-independent macOS template image.
/// Top-left is solid, top-right is outlined (standing in for the orange accent tile), and the
/// two bottom tiles use 45% alpha so AppKit tints them as secondary menu bar ink in both
/// light and dark appearances.
fn build_status_bar_icon() -> Retained<NSImage> {
    let size = NSSize::new(STATUS_BAR_ICON_SIZE_PT, STATUS_BAR_ICON_SIZE_PT);
    let handler = RcBlock::new(|dst_rect: NSRect| -> Bool {
        let s = (dst_rect.size.width / STATUS_BAR_ICON_SIZE_PT)
            .min(dst_rect.size.height / STATUS_BAR_ICON_SIZE_PT);
        let ox = dst_rect.origin.x + (dst_rect.size.width - STATUS_BAR_ICON_SIZE_PT * s) / 2.0;
        let oy = dst_rect.origin.y + (dst_rect.size.height - STATUS_BAR_ICON_SIZE_PT * s) / 2.0;

        let tile = 6.5 * s;
        let radius = 1.6 * s;
        let stroke = 1.5 * s;
        let half_stroke = stroke / 2.0;

        let primary = NSColor::blackColor();
        let muted = primary.colorWithAlphaComponent(0.45);

        // Top-left tile: solid primary
        primary.setFill();
        let tl = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            NSRect::new(NSPoint::new(ox + 1.5 * s, oy + 1.5 * s), NSSize::new(tile, tile)),
            radius,
            radius,
        );
        tl.fill();

        // Top-right tile: outlined primary (inset by half_stroke so outer edge aligns with 10..16.5)
        primary.setStroke();
        let tr_size = tile - stroke;
        let tr_radius = (radius - half_stroke).max(0.0);
        let tr = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            NSRect::new(
                NSPoint::new(ox + 10.0 * s + half_stroke, oy + 1.5 * s + half_stroke),
                NSSize::new(tr_size, tr_size),
            ),
            tr_radius,
            tr_radius,
        );
        tr.setLineWidth(stroke);
        tr.stroke();

        // Bottom-left & bottom-right tiles: muted fill
        muted.setFill();
        for x in [1.5_f64, 10.0_f64] {
            let b = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                NSRect::new(NSPoint::new(ox + x * s, oy + 10.0 * s), NSSize::new(tile, tile)),
                radius,
                radius,
            );
            b.fill();
        }

        Bool::YES
    });

    let image = NSImage::imageWithSize_flipped_drawingHandler(size, true, &handler);
    image.setTemplate(true);
    image.setAccessibilityDescription(Some(&NSString::from_str("Fleet Next")));
    image
}

pub struct StatusBarController {
    item: Retained<NSStatusItem>,
    _target: Retained<StatusBarTarget>,
    current_tooltip: String,
}

impl StatusBarController {
    pub fn new() -> Option<(Self, mpsc::UnboundedReceiver<StatusBarAnchor>)> {
        let mtm = MainThreadMarker::new()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let bar = NSStatusBar::systemStatusBar();
        let icon = build_status_bar_icon();
        let item = bar.statusItemWithLength(NSSquareStatusItemLength);
        let target = StatusBarTarget::new(mtm, tx);

        if let Some(button) = item.button(mtm) {
            unsafe {
                button.setTarget(Some(&target));
                button.setAction(Some(sel!(onStatusItemClick:)));
            }
            button.setTitle(&NSString::from_str(""));
            button.setImage(Some(&icon));
            button.setImagePosition(NSCellImagePosition::ImageOnly);
            button.setImageScaling(NSImageScaling::ScaleProportionallyDown);
        }

        let mut controller = Self {
            item,
            _target: target,
            current_tooltip: String::new(),
        };
        controller.set_tooltip("Fleet Next …");
        Some((controller, rx))
    }

    pub fn set_tooltip(&mut self, tooltip: &str) {
        if self.current_tooltip == tooltip {
            return;
        }
        self.current_tooltip = tooltip.to_string();
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(button) = self.item.button(mtm) else {
            return;
        };
        if tooltip.is_empty() {
            button.setToolTip(None);
        } else {
            button.setToolTip(Some(&NSString::from_str(tooltip)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_monochrome_template_status_bar_icon() {
        let image = build_status_bar_icon();
        let size = image.size();
        assert_eq!(size.width, STATUS_BAR_ICON_SIZE_PT);
        assert_eq!(size.height, STATUS_BAR_ICON_SIZE_PT);
        assert!(image.isTemplate());
        assert_eq!(
            image
                .accessibilityDescription()
                .map(|s| s.to_string())
                .as_deref(),
            Some("Fleet Next")
        );
        let tiff = image
            .TIFFRepresentation()
            .expect("drawing handler should rasterize to TIFF");
        assert!(!tiff.is_empty());
    }
}
