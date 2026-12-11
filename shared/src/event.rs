use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use crate::{
    BlacklistRule, ClipboardContent, ClipboardSource, ContentHash, FileOffer, InlineContent,
    PeerId, PeerMode, TransferId, TransferKey,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferAction {
    Reject,
    ChooseFolder,
    UseDownloads,
}

/// Inputs from the shell. Peer IDs in network events must already be authenticated.
#[derive(Debug)]
pub enum Event {
    Pause,
    Resume,
    Configure {
        peers: BTreeMap<PeerId, PeerMode>,
        blacklist: Vec<BlacklistRule>,
        threshold_bytes: usize,
    },
    LocalClipboard {
        source: Option<ClipboardSource>,
        content: ClipboardContent,
        transfer_id: TransferId,
    },
    RemoteClipboard {
        peer: PeerId,
        content: InlineContent,
        hash: ContentHash,
    },
    RemoteOffer {
        peer: PeerId,
        offer: FileOffer,
    },
    OfferAction {
        transfer: TransferKey,
        action: OfferAction,
    },
    DestinationSelected {
        transfer: TransferKey,
        directory: Option<PathBuf>,
    },
    DownloadProgress {
        transfer: TransferKey,
        received: u64,
        elapsed: Duration,
    },
    /// Report success only after every file is verified and committed to the destination.
    DownloadFinished {
        transfer: TransferKey,
        succeeded: bool,
    },
}
