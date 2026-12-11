use crux_core::{App, Command};

use crate::{
    BlacklistRule, ClipboardContent, ClipboardSource, ContentHash, Effect, Event, FileOffer,
    InlineContent, Model, PeerId, PeerMode, ServiceState, ShellOperation, TransferId, TransferKey,
    TransferSession, TransferSource, TransferState, ViewModel,
};

#[derive(Default)]
pub struct Application;

impl App for Application {
    type Event = Event;
    type Model = Model;
    type ViewModel = ViewModel;
    type Effect = Effect;

    fn update(&self, event: Event, model: &mut Model) -> Command<Effect, Event> {
        match handle_event(model, event) {
            Some(operation) => Command::notify_shell(operation).into(),
            None => Command::done(),
        }
    }

    fn view(&self, model: &Model) -> ViewModel {
        ViewModel {
            state: model.state,
            trusted_peer_count: model.peers.len(),
        }
    }
}

fn handle_event(model: &mut Model, event: Event) -> Option<ShellOperation> {
    match event {
        Event::Pause => model.state = ServiceState::Paused,
        Event::Resume => model.state = ServiceState::Active,
        Event::Configure {
            peers,
            blacklist,
            threshold_bytes,
        } => {
            model.peers = peers;
            model.blacklist = blacklist;
            model.threshold_bytes = threshold_bytes;
        }
        Event::LocalClipboard {
            source,
            content,
            transfer_id,
        } => {
            return local_clipboard(model, source.as_ref(), content, transfer_id);
        }
        Event::RemoteClipboard {
            peer,
            content,
            hash,
        } => {
            return remote_clipboard(model, peer, content, hash);
        }
        Event::RemoteOffer { peer, offer } => return remote_offer(model, peer, offer),
        Event::OfferAction { transfer, action } => {
            return transfer::approve(model, transfer, action);
        }
        Event::DestinationSelected {
            transfer,
            directory,
        } => {
            return transfer::select_destination(model, transfer, directory);
        }
        Event::DownloadProgress {
            transfer,
            received,
            elapsed,
        } => {
            return transfer::progress(model, transfer, received, elapsed);
        }
        Event::DownloadFinished {
            transfer,
            succeeded,
        } => {
            return transfer::finish(model, transfer, succeeded);
        }
    }
    None
}

fn local_clipboard(
    model: &mut Model,
    source: Option<&ClipboardSource>,
    content: ClipboardContent,
    id: TransferId,
) -> Option<ShellOperation> {
    if model.state == ServiceState::Paused
        || !BlacklistRule::allows_capture(&model.blacklist, source)
    {
        return None;
    }
    let peers: Vec<_> = model
        .peers
        .iter()
        .filter_map(|(&peer, mode)| (*mode != PeerMode::ReceiveOnly).then_some(peer))
        .collect();
    if peers.is_empty() || matches!(&content, ClipboardContent::Files(files) if files.is_empty()) {
        return None;
    }
    let hash = content.hash();
    if !record_clipboard(model, hash) {
        return None;
    }
    match content {
        ClipboardContent::Inline(content) if content.len() < model.threshold_bytes => {
            Some(ShellOperation::SendInline {
                peers,
                content,
                hash,
            })
        }
        ClipboardContent::Inline(content) => Some(ShellOperation::SendOffer {
            peers,
            offer: FileOffer {
                id,
                files: vec![content.file_meta()],
            },
            source: TransferSource::Inline(content),
        }),
        ClipboardContent::Files(files) => Some(ShellOperation::SendOffer {
            peers,
            offer: FileOffer {
                id,
                files: files.iter().map(|file| file.meta.clone()).collect(),
            },
            source: TransferSource::Files(files),
        }),
    }
}

fn remote_clipboard(
    model: &mut Model,
    peer: PeerId,
    content: InlineContent,
    hash: ContentHash,
) -> Option<ShellOperation> {
    if accepts_sync(model, peer) && content.hash() == hash && record_clipboard(model, hash) {
        Some(ShellOperation::WriteClipboard(content))
    } else {
        None
    }
}

fn accepts_sync(model: &Model, peer: PeerId) -> bool {
    model.state == ServiceState::Active
        && matches!(
            model.peers.get(&peer),
            Some(PeerMode::Bidirectional | PeerMode::ReceiveOnly)
        )
}

fn record_clipboard(model: &mut Model, hash: ContentHash) -> bool {
    model.last_clipboard_hash.replace(hash) != Some(hash)
}

fn remote_offer(model: &mut Model, peer: PeerId, offer: FileOffer) -> Option<ShellOperation> {
    use std::collections::btree_map::Entry;

    if !accepts_sync(model, peer) || offer.files.is_empty() {
        return None;
    }
    let transfer = TransferKey { peer, id: offer.id };
    let Entry::Vacant(entry) = model.downloads.entry(transfer) else {
        return None;
    };
    let total_bytes = offer
        .files
        .iter()
        .try_fold(0_u64, |sum, file| sum.checked_add(file.size))?;
    entry.insert(TransferSession {
        offer: offer.clone(),
        total_bytes,
        state: TransferState::PendingApproval,
    });
    Some(ShellOperation::ShowOfferNotification { transfer, offer })
}

mod transfer;

#[cfg(test)]
mod tests;
