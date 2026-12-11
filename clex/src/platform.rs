use std::{
    io,
    path::{Path, PathBuf},
};

use shared::{
    BlacklistRule, ClipboardContent, ClipboardSource, FileOffer, OfferAction, TransferKey,
};

/// A platform clipboard revision observed without reading its payload.
#[derive(Debug)]
pub struct ClipboardChange {
    pub revision: u64,
    pub source: Option<ClipboardSource>,
}

pub trait PlatformDriver {
    /// Observe clipboard changes and report the source when it can be identified.
    fn poll_clipboard(
        &mut self,
        blacklist: &[BlacklistRule],
    ) -> io::Result<Option<ClipboardChange>>;

    /// Read an approved observation. Return no content if its revision is stale or concealed.
    fn read_clipboard(&mut self, change: &ClipboardChange) -> io::Result<Option<ClipboardContent>>;

    /// Write text, an image, or files and suppress notifications for that local write.
    fn write_clipboard(&mut self, content: &ClipboardContent) -> io::Result<()>;

    fn blacklist_candidates(&mut self) -> io::Result<Vec<ClipboardSource>>;

    /// Show Reject, Choose Folder, and Downloads actions for this transfer.
    fn show_offer_notification(
        &mut self,
        transfer: TransferKey,
        offer: &FileOffer,
    ) -> io::Result<()>;

    fn poll_offer_action(&mut self) -> io::Result<Option<(TransferKey, OfferAction)>>;

    /// Start tracking an approved download at its chosen destination.
    fn start_download_notification(
        &mut self,
        transfer: TransferKey,
        directory: &Path,
    ) -> io::Result<()>;

    /// Update the transfer's progress indicator with a percentage in 0..=100.
    fn update_progress_notification(
        &mut self,
        transfer: TransferKey,
        percent: u8,
    ) -> io::Result<()>;

    fn finish_notification(&mut self, transfer: TransferKey, succeeded: bool) -> io::Result<()>;

    /// Use the system Downloads directory or present a folder picker. None indicates cancellation.
    fn select_download_directory(&mut self, use_downloads: bool) -> io::Result<Option<PathBuf>>;
}

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "windows")]
pub mod windows;

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn local_file(path: PathBuf) -> io::Result<shared::LocalFile> {
    use sha2::{Digest, Sha256};

    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| io::Error::other("invalid clipboard filename"))?
        .to_owned();
    if !path.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard path is not a regular file",
        ));
    }
    let mut file = std::fs::File::open(&path)?;
    let mut digest = Sha256::new();
    let size = io::copy(&mut file, &mut digest)?;
    Ok(shared::LocalFile {
        path,
        meta: shared::FileMeta {
            name,
            size,
            sha256: digest.finalize().into(),
        },
    })
}

pub fn blacklist_candidates() -> io::Result<Vec<ClipboardSource>> {
    #[cfg(target_os = "linux")]
    return linux::candidates();
    #[cfg(target_os = "macos")]
    return macos::candidates();
    #[cfg(target_os = "windows")]
    return windows::candidates();
}
