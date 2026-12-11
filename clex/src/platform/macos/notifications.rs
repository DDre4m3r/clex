use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
};

use block2::{DynBlock, RcBlock};
use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::{
    NSArray, NSBundle, NSError, NSObject, NSProgress, NSProgressFileOperationKindDownloading,
    NSProgressKindFile, NSSet, NSString,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction,
    UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
    UNNotificationDismissActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use shared::{FileOffer, OfferAction, TransferKey};

use super::clipboard::file_url;

const CATEGORY: &str = "CLEX_FILE_OFFER";
const ACTIONS: [(&str, &str, OfferAction); 3] = [
    ("reject", "Отменить", OfferAction::Reject),
    ("choose-folder", "Загрузить в...", OfferAction::ChooseFolder),
    ("downloads", "Загрузить", OfferAction::UseDownloads),
];

define_class!(
    // SAFETY: NSObject is an appropriate superclass, and the sender is safe on callback threads.
    #[unsafe(super(NSObject))]
    #[ivars = Sender<(TransferKey, OfferAction)>]
    struct NotificationDelegate;

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            complete: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            complete.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_respond(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            complete: &DynBlock<dyn Fn()>,
        ) {
            let action_id = response.actionIdentifier();
            // The framework provides this static identifier for an explicit dismissal.
            let action = if *action_id == *unsafe { UNNotificationDismissActionIdentifier } {
                Some(OfferAction::Reject)
            } else {
                action_for(&action_id.to_string())
            };
            let identifier = response.notification().request().identifier();
            if let (Some(key), Some(action)) = (transfer_key(&identifier.to_string()), action) {
                let _ = self.ivars().send((key, action));
            }
            complete.call(());
        }
    }
);

pub(super) struct Notifications {
    center: Retained<UNUserNotificationCenter>,
    _delegate: Retained<NotificationDelegate>,
    actions: Receiver<(TransferKey, OfferAction)>,
    authorization: Receiver<io::Result<()>>,
    authorized: Option<bool>,
    pending: BTreeMap<TransferKey, Retained<UNNotificationRequest>>,
    errors: Receiver<io::Error>,
    error_sender: Sender<io::Error>,
    progress: BTreeMap<TransferKey, PublishedProgress>,
}

impl Notifications {
    pub(super) fn new() -> io::Result<Self> {
        let bundle = NSBundle::mainBundle();
        if bundle.bundleIdentifier().is_none() || !bundle.bundlePath().to_string().ends_with(".app")
        {
            return Err(io::Error::other(
                "macOS notifications require the Clex.app bundle",
            ));
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let (sender, actions) = mpsc::channel();
        let delegate = NotificationDelegate::alloc().set_ivars(sender);
        // SAFETY: Initialize our allocated NSObject subclass exactly once.
        let delegate: Retained<NotificationDelegate> = unsafe { msg_send![super(delegate), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        register_actions(&center);

        let (auth_sender, authorization) = mpsc::channel();
        let authorize = RcBlock::new(move |granted: objc2::runtime::Bool, error: *mut NSError| {
            // The framework owns the optional NSError throughout this completion handler.
            let result = if let Some(error) = unsafe { error.as_ref() } {
                Err(io::Error::other(error.localizedDescription().to_string()))
            } else if granted.as_bool() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Clex notifications are disabled in macOS",
                ))
            };
            let _ = auth_sender.send(result);
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert,
            &authorize,
        );
        let (error_sender, errors) = mpsc::channel();
        Ok(Self {
            center,
            _delegate: delegate,
            actions,
            authorization,
            authorized: None,
            pending: BTreeMap::new(),
            errors,
            error_sender,
            progress: BTreeMap::new(),
        })
    }

    pub(super) fn offer(&mut self, transfer: TransferKey, offer: &FileOffer) -> io::Result<()> {
        let body = offer
            .files
            .iter()
            .take(3)
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let title = format!("Clex · Файлы ({})", offer.files.len());
        self.post(transfer, &title, &body, true)
    }

    pub(super) fn poll_action(&mut self) -> io::Result<Option<(TransferKey, OfferAction)>> {
        if self.authorized.is_none() {
            match self.authorization.try_recv() {
                Ok(Ok(())) => {
                    self.authorized = Some(true);
                    for request in std::mem::take(&mut self.pending).into_values() {
                        self.schedule(&request);
                    }
                }
                Ok(Err(error)) => {
                    self.authorized = Some(false);
                    self.pending.clear();
                    return Err(error);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.authorized = Some(false);
                    self.pending.clear();
                    return Err(io::Error::other(
                        "macOS notification authorization was interrupted",
                    ));
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Ok(error) = self.errors.try_recv() {
            return Err(error);
        }
        Ok(self.actions.try_recv().ok())
    }

    pub(super) fn start(&mut self, transfer: TransferKey, directory: &Path) -> io::Result<()> {
        let progress = PublishedProgress::new(directory)?;
        self.progress.insert(transfer, progress);
        self.update(transfer, 0)
    }

    pub(super) fn update(&mut self, transfer: TransferKey, percent: u8) -> io::Result<()> {
        let percent = percent.min(100);
        if let Some(progress) = self.progress.get(&transfer) {
            progress.0.setCompletedUnitCount(i64::from(percent.min(99)));
        }
        let body = format!("{} · {percent}%", progress_bar(percent));
        self.post(transfer, "Clex · Загрузка", &body, false)
    }

    pub(super) fn finish(&mut self, transfer: TransferKey, succeeded: bool) -> io::Result<()> {
        if let Some(progress) = self.progress.remove(&transfer)
            && succeeded
        {
            progress.0.setCompletedUnitCount(100);
        }
        let (title, body) = if succeeded {
            ("Clex · Загрузка завершена", "Файлы сохранены")
        } else {
            ("Clex · Ошибка загрузки", "Передача не завершена")
        };
        self.post(transfer, title, body, false)
    }

    fn post(
        &mut self,
        transfer: TransferKey,
        title: &str,
        body: &str,
        offer: bool,
    ) -> io::Result<()> {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        if offer {
            content.setCategoryIdentifier(&NSString::from_str(CATEGORY));
        }
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&identifier(transfer)),
            &content,
            None,
        );
        match self.authorized {
            Some(true) => self.schedule(&request),
            None => {
                self.pending.insert(transfer, request);
            }
            Some(false) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Clex notifications are disabled in macOS",
                ));
            }
        }
        Ok(())
    }

    fn schedule(&self, request: &UNNotificationRequest) {
        let errors = self.error_sender.clone();
        let completion = RcBlock::new(move |error: *mut NSError| {
            // The framework owns the optional NSError throughout this completion handler.
            if let Some(error) = unsafe { error.as_ref() } {
                let _ = errors.send(io::Error::other(error.localizedDescription().to_string()));
            }
        });
        self.center
            .addNotificationRequest_withCompletionHandler(request, Some(&completion));
    }
}

struct PublishedProgress(Retained<NSProgress>);

impl PublishedProgress {
    fn new(directory: &Path) -> io::Result<Self> {
        let url = file_url(directory, true)?;
        let progress = NSProgress::discreteProgressWithTotalUnitCount(100);
        // These immutable constants describe the progress object to system observers.
        unsafe {
            progress.setKind(Some(NSProgressKindFile));
            progress.setFileOperationKind(Some(NSProgressFileOperationKindDownloading));
        }
        progress.setFileURL(Some(&url));
        progress.setCancellable(false);
        progress.publish();
        Ok(Self(progress))
    }
}

impl Drop for PublishedProgress {
    fn drop(&mut self) {
        self.0.unpublish();
    }
}

fn register_actions(center: &UNUserNotificationCenter) {
    let actions: Vec<_> = ACTIONS
        .iter()
        .map(|(id, title, action)| {
            let options = if *action == OfferAction::Reject {
                UNNotificationActionOptions::Destructive
            } else {
                UNNotificationActionOptions::empty()
            };
            UNNotificationAction::actionWithIdentifier_title_options(
                &NSString::from_str(id),
                &NSString::from_str(title),
                options,
            )
        })
        .collect();
    let category = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        &NSString::from_str(CATEGORY),
        &NSArray::from_retained_slice(&actions),
        &NSArray::new(),
        UNNotificationCategoryOptions::CustomDismissAction,
    );
    center.setNotificationCategories(&NSSet::from_slice(&[&*category]));
}

fn identifier(transfer: TransferKey) -> String {
    format!(
        "clex.{}.{}",
        hex::encode(transfer.peer),
        hex::encode(transfer.id)
    )
}

fn transfer_key(identifier: &str) -> Option<TransferKey> {
    let (peer, id) = identifier.strip_prefix("clex.")?.split_once('.')?;
    let mut key = TransferKey {
        peer: [0; 32],
        id: [0; 16],
    };
    hex::decode_to_slice(peer, &mut key.peer).ok()?;
    hex::decode_to_slice(id, &mut key.id).ok()?;
    Some(key)
}

fn action_for(id: &str) -> Option<OfferAction> {
    ACTIONS
        .iter()
        .find(|(identifier, _, _)| *identifier == id)
        .map(|(_, _, action)| *action)
}

fn progress_bar(percent: u8) -> String {
    let filled = usize::from(percent.min(100) / 10);
    format!("{}{}", "━".repeat(filled), "─".repeat(10 - filled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_progress_tracks_the_download_directory() {
        objc2::rc::autoreleasepool(|_| {
            let directory = tempfile::tempdir().unwrap();
            let progress = PublishedProgress::new(directory.path()).unwrap();
            let url = progress.0.fileURL().unwrap();
            assert_eq!(
                super::super::clipboard::path_from_url(&url).unwrap(),
                directory.path()
            );
            assert_eq!(progress.0.totalUnitCount(), 100);
            progress.0.setCompletedUnitCount(50);
            assert_eq!(progress.0.fractionCompleted(), 0.5);
            progress.0.setCompletedUnitCount(100);
            assert!(progress.0.isFinished());
        });
    }

    #[test]
    fn notification_actions_keep_the_peer_and_transfer_identity() {
        let key = TransferKey {
            peer: [7; 32],
            id: [9; 16],
        };
        assert_eq!(transfer_key(&identifier(key)), Some(key));
        assert_eq!(transfer_key("other"), None);
        assert_eq!(action_for("reject"), Some(OfferAction::Reject));
        assert_eq!(action_for("choose-folder"), Some(OfferAction::ChooseFolder));
        assert_eq!(action_for("downloads"), Some(OfferAction::UseDownloads));
        assert_eq!(action_for("other"), None);
        assert_eq!(progress_bar(100), "━━━━━━━━━━");
    }
}
