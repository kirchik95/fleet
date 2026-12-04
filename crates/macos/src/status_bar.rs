use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSFont, NSFontWeightMedium, NSScreen, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObjectProtocol, NSString};
use tokio::sync::mpsc;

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
    #[name = "FleetStatusBarTarget"]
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

pub struct StatusBarController {
    item: Retained<NSStatusItem>,
    _target: Retained<StatusBarTarget>,
    current_title: String,
}

impl StatusBarController {
    pub fn new() -> Option<(Self, mpsc::UnboundedReceiver<StatusBarAnchor>)> {
        let mtm = MainThreadMarker::new()?;
        let (tx, rx) = mpsc::unbounded_channel();
        let bar = NSStatusBar::systemStatusBar();
        let item = bar.statusItemWithLength(NSVariableStatusItemLength);
        let target = StatusBarTarget::new(mtm, tx);

        if let Some(button) = item.button(mtm) {
            unsafe {
                button.setTarget(Some(&target));
                button.setAction(Some(sel!(onStatusItemClick:)));
                let font = NSFont::monospacedSystemFontOfSize_weight(11.5, NSFontWeightMedium);
                button.setFont(Some(&font));
            }
        }

        let mut controller = Self {
            item,
            _target: target,
            current_title: String::new(),
        };
        controller.set_title("FLEET …");
        Some((controller, rx))
    }

    pub fn set_title(&mut self, title: &str) {
        if self.current_title == title {
            return;
        }
        self.current_title = title.to_string();
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(button) = self.item.button(mtm) else {
            return;
        };
        button.setTitle(&NSString::from_str(title));
    }
}
