use std::path::PathBuf;

use crux_core::{OperationKind, capability::Operation, macros::effect, operation};

use crate::{ContentHash, FileOffer, InlineContent, PeerId, TransferKey, TransferSource};

#[effect]
#[derive(Debug)]
pub enum Effect {
    Shell(ShellOperation),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ShellOperation {
    SendInline {
        peers: Vec<PeerId>,
        content: InlineContent,
        hash: ContentHash,
    },
    WriteClipboard(InlineContent),
    SendOffer {
        peers: Vec<PeerId>,
        offer: FileOffer,
        source: TransferSource,
    },
    ShowOfferNotification {
        transfer: TransferKey,
        offer: FileOffer,
    },
    PickFolder {
        transfer: TransferKey,
        use_downloads: bool,
    },
    AcceptOffer {
        transfer: TransferKey,
        directory: PathBuf,
        offer: FileOffer,
    },
    RejectOffer(TransferKey),
    UpdateProgressNotification {
        transfer: TransferKey,
        percent: u8,
    },
    FinishNotification {
        transfer: TransferKey,
        succeeded: bool,
    },
}

impl Operation for ShellOperation {
    type Output = ();
    const KIND: Option<OperationKind> = Some(OperationKind::Notify);
}

impl operation::Notify for ShellOperation {}
