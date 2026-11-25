use eframe::egui;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained, sel};
use objc2_app_kit::{NSApplication, NSApplicationWillFinishLaunchingNotification};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter, NSObject,
};
use std::{cell::RefCell, path::PathBuf};

const CORE_EVENT: u32 = u32::from_be_bytes(*b"aevt");
const OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

thread_local! {
    static OPEN_STATE: RefCell<OpenState> = RefCell::default();
}

#[derive(Default)]
struct OpenState {
    project: Option<PathBuf>,
    context: Option<egui::Context>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    pub(crate) struct OpenDocuments;

    impl OpenDocuments {
        #[unsafe(method(registerOpenDocuments:))]
        fn register_open_documents(&self, _notification: &NSNotification) {
            let manager = NSAppleEventManager::sharedAppleEventManager();
            unsafe {
                let _: () = msg_send![&*manager,
                    setEventHandler: self,
                    andSelector: sel!(handleOpenDocuments:withReply:),
                    forEventClass: CORE_EVENT,
                    andEventID: OPEN_DOCUMENTS
                ];
            }
        }

        #[unsafe(method(handleOpenDocuments:withReply:))]
        fn handle_open_documents(
            &self,
            event: &NSAppleEventDescriptor,
            _reply: Option<&NSAppleEventDescriptor>,
        ) {
            // The direct parameter of an Open Documents event is a list of file descriptors.
            let files: Option<Retained<NSAppleEventDescriptor>> =
                unsafe { msg_send![event, paramDescriptorForKeyword: DIRECT_OBJECT] };
            let Some(files) = files else { return };
            let project = (1..=files.numberOfItems())
                .filter_map(|index| files.descriptorAtIndex(index)?.fileURLValue()?.path())
                .map(|path| PathBuf::from(path.to_string()))
                .find(|path| {
                    path.extension()
                        .is_some_and(|extension| ["beaver", "beavergoz", "goz"].iter().any(|kind| extension.eq_ignore_ascii_case(kind)))
                });
            if let Some(project) = project {
                OPEN_STATE.with_borrow_mut(|state| {
                    state.project = Some(project);
                    if let Some(ctx) = &state.context {
                        ctx.request_repaint();
                    }
                });
            }
        }
    }
);

impl OpenDocuments {
    pub(crate) fn install() -> Retained<Self> {
        let mtm =
            MainThreadMarker::new().expect("Finder events must be installed on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        let handler: Retained<Self> = unsafe { msg_send![mtm.alloc::<Self>(), init] };
        // AppKit installs its handlers during launch. Replace its Open Documents
        // handler before it dispatches the project that launched the app.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &handler,
                sel!(registerOpenDocuments:),
                Some(NSApplicationWillFinishLaunchingNotification),
                Some(&app),
            );
        }
        handler
    }
}

pub(crate) fn attach(ctx: &egui::Context) {
    OPEN_STATE.with_borrow_mut(|state| state.context = Some(ctx.clone()));
}

pub(crate) fn take_project() -> Option<PathBuf> {
    OPEN_STATE.with_borrow_mut(|state| state.project.take())
}
