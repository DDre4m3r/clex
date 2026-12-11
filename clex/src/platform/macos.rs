use std::{
    io,
    path::{Path, PathBuf},
};

use objc2::{MainThreadMarker, rc::autoreleasepool};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSModalResponseOK, NSOpenPanel, NSPasteboard,
};
use objc2_foundation::{NSDate, NSRunLoop};
use shared::{
    BlacklistRule, ClipboardContent, ClipboardSource, FileOffer, OfferAction, TransferKey,
};

use super::{ClipboardChange, PlatformDriver};
use clipboard::{Clipboard, path_from_url};
use notifications::Notifications;

mod clipboard;
mod notifications;

pub struct MacosDriver {
    main: MainThreadMarker,
    clipboard: Clipboard,
    notifications: Notifications,
}

impl MacosDriver {
    pub fn new(main: MainThreadMarker) -> io::Result<Self> {
        autoreleasepool(|_| {
            let notifications = Notifications::new()?;
            let application = NSApplication::sharedApplication(main);
            application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            application.finishLaunching();
            Ok(Self {
                main,
                clipboard: Clipboard::new(NSPasteboard::generalPasteboard()),
                notifications,
            })
        })
    }
}

pub fn candidates() -> io::Result<Vec<ClipboardSource>> {
    autoreleasepool(|_| Ok(clipboard::candidates()))
}

impl PlatformDriver for MacosDriver {
    fn poll_clipboard(
        &mut self,
        blacklist: &[BlacklistRule],
    ) -> io::Result<Option<ClipboardChange>> {
        autoreleasepool(|_| Ok(self.clipboard.poll(blacklist)))
    }

    fn read_clipboard(&mut self, change: &ClipboardChange) -> io::Result<Option<ClipboardContent>> {
        autoreleasepool(|_| self.clipboard.read(change))
    }

    fn write_clipboard(&mut self, content: &ClipboardContent) -> io::Result<()> {
        autoreleasepool(|_| self.clipboard.write(content))
    }

    fn blacklist_candidates(&mut self) -> io::Result<Vec<ClipboardSource>> {
        candidates()
    }

    fn show_offer_notification(
        &mut self,
        transfer: TransferKey,
        offer: &FileOffer,
    ) -> io::Result<()> {
        autoreleasepool(|_| self.notifications.offer(transfer, offer))
    }

    fn poll_offer_action(&mut self) -> io::Result<Option<(TransferKey, OfferAction)>> {
        autoreleasepool(|_| {
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.001));
            self.notifications.poll_action()
        })
    }

    fn start_download_notification(
        &mut self,
        transfer: TransferKey,
        directory: &Path,
    ) -> io::Result<()> {
        autoreleasepool(|_| self.notifications.start(transfer, directory))
    }

    fn update_progress_notification(
        &mut self,
        transfer: TransferKey,
        percent: u8,
    ) -> io::Result<()> {
        autoreleasepool(|_| self.notifications.update(transfer, percent))
    }

    fn finish_notification(&mut self, transfer: TransferKey, succeeded: bool) -> io::Result<()> {
        autoreleasepool(|_| self.notifications.finish(transfer, succeeded))
    }

    fn select_download_directory(&mut self, use_downloads: bool) -> io::Result<Option<PathBuf>> {
        if use_downloads {
            return directories::UserDirs::new()
                .and_then(|dirs| dirs.download_dir().map(PathBuf::from))
                .map(Some)
                .ok_or_else(|| io::Error::other("system Downloads directory is unavailable"));
        }
        autoreleasepool(|_| {
            let panel = NSOpenPanel::openPanel(self.main);
            panel.setCanChooseDirectories(true);
            panel.setCanChooseFiles(false);
            panel.setCanCreateDirectories(true);
            panel.setAllowsMultipleSelection(false);
            NSApplication::sharedApplication(self.main).activate();
            if panel.runModal() == NSModalResponseOK {
                panel.URL().as_deref().map(path_from_url).transpose()
            } else {
                Ok(None)
            }
        })
    }
}
