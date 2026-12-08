//! Finder "Open With" / double-click: macOS sends a kAEOpenDocuments Apple
//! Event, not argv, and winit 0.30 drops it. We install our own handler with
//! NSAppleEventManager. AppKit installs its default handlers during
//! finishLaunching, so we (re)install ours on NSApplicationWillFinishLaunching,
//! which fires after that and before the launch-time 'odoc' event is dispatched.
//! Only works when running as a .app bundle whose Info.plist declares the types.

use objc2::rc::Retained;
use objc2::runtime::NSObject;
use objc2::{define_class, msg_send, sel, AllocAnyThread};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter, NSString};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static CTX: OnceLock<egui::Context> = OnceLock::new();

const K_CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
const K_AE_OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
const KEY_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "RawsightOpenHandler"]
    struct Handler;

    impl Handler {
        #[unsafe(method(handleOpen:withReply:))]
        fn handle_open(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            let list: Option<Retained<NSAppleEventDescriptor>> = unsafe { msg_send![event, paramDescriptorForKeyword: KEY_DIRECT_OBJECT] };
            let Some(list) = list else { return };
            let mut v = OPENED.lock().unwrap();
            for i in 1..=list.numberOfItems() {
                if let Some(path) = list.descriptorAtIndex(i).and_then(|d| d.fileURLValue()).and_then(|u| u.path()) {
                    v.push(PathBuf::from(path.to_string()));
                }
            }
            if let Some(ctx) = CTX.get() {
                ctx.request_repaint();
            }
        }

        #[unsafe(method(willFinishLaunching:))]
        fn will_finish(&self, _n: &NSNotification) {
            install(self);
        }
    }
);

fn install(h: &Handler) {
    let mgr = NSAppleEventManager::sharedAppleEventManager();
    unsafe {
        let _: () = msg_send![&*mgr, setEventHandler: h, andSelector: sel!(handleOpen:withReply:), forEventClass: K_CORE_EVENT_CLASS, andEventID: K_AE_OPEN_DOCUMENTS];
    }
}

/// Call before the event loop runs (eframe `event_loop_builder` hook).
pub fn register() {
    let h: Retained<Handler> = unsafe { msg_send![Handler::alloc(), init] };
    install(&h);
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &h,
            sel!(willFinishLaunching:),
            Some(&NSString::from_str("NSApplicationWillFinishLaunchingNotification")),
            None,
        );
    }
    std::mem::forget(h); // lives for the whole process
}

pub fn set_ctx(ctx: &egui::Context) {
    let _ = CTX.set(ctx.clone());
}

/// Files Finder asked us to open since the last call.
pub fn take_opened() -> Vec<PathBuf> {
    std::mem::take(&mut *OPENED.lock().unwrap())
}
