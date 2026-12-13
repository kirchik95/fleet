//! Native job notifications. Only an explicit user action can request permission.
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, ProtocolObject};
use objc2::{AnyThread, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationSettings,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use std::ptr::NonNull;
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Permission {
    Undetermined,
    Allowed,
    Denied,
    Failed,
}

define_class!(
    // SAFETY: Stateless NSObject subclass. macOS may call the delegate off the main thread.
    #[unsafe(super(NSObject))]
    #[name = "FleetJobNotificationDelegate"]
    #[ivars = ()]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            complete: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            // Foreground applications otherwise receive no banner.
            complete
                .call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List,));
        }
    }
);

pub struct NotificationCenter {
    center: Retained<UNUserNotificationCenter>,
    // UNUserNotificationCenter keeps only a weak reference to its delegate.
    _delegate: Retained<Delegate>,
}

impl NotificationCenter {
    pub fn for_app() -> Option<Self> {
        // Calling currentNotificationCenter outside an application bundle can raise an exception.
        let id = NSBundle::mainBundle().bundleIdentifier()?.to_string();
        if !matches!(
            id.as_str(),
            "io.github.kirchik95.fleet.next.live" | "io.github.kirchik95.fleet.next"
        ) {
            return None;
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let this = Delegate::alloc().set_ivars(());
        // SAFETY: NSObject's designated initializer, on a fresh instance.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(this), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        Some(Self {
            center,
            _delegate: delegate,
        })
    }

    pub fn request_permission(&self) -> mpsc::Receiver<Permission> {
        let (tx, rx) = mpsc::channel(1);
        let done = RcBlock::new(move |granted: Bool, error: *mut NSError| {
            let _ = tx.try_send(if !error.is_null() {
                Permission::Failed
            } else if granted.as_bool() {
                Permission::Allowed
            } else {
                Permission::Denied
            });
        });
        self.center
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert,
                &done,
            );
        rx
    }

    pub fn permission(&self) -> mpsc::Receiver<Permission> {
        let (tx, rx) = mpsc::channel(1);
        let done = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: Apple supplies the settings object for the duration of this callback.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            let _ = tx.try_send(match status {
                UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Provisional => {
                    Permission::Allowed
                }
                UNAuthorizationStatus::Denied => Permission::Denied,
                _ => Permission::Undetermined,
            });
        });
        self.center
            .getNotificationSettingsWithCompletionHandler(&done);
        rx
    }

    pub fn post(&self, id: &str, title: &str, body: &str) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(id),
            &content,
            None,
        );
        let done = RcBlock::new(|error: *mut NSError| {
            if !error.is_null() {
                // SAFETY: A non-null error remains valid until the completion block returns.
                eprintln!(
                    "Fleet notification failed: {}",
                    unsafe { &*error }.localizedDescription()
                );
            }
        });
        self.center
            .addNotificationRequest_withCompletionHandler(&request, Some(&done));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unbundled_executables_skip_the_notification_center() {
        assert!(NotificationCenter::for_app().is_none());
    }
}
