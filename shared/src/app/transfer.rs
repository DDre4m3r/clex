use std::{path::PathBuf, time::Duration};

use crate::{Model, OfferAction, ShellOperation, TransferKey, TransferState};

pub(super) fn approve(
    model: &mut Model,
    transfer: TransferKey,
    action: OfferAction,
) -> Option<ShellOperation> {
    let session = model.downloads.get_mut(&transfer)?;
    if session.state != TransferState::PendingApproval {
        return None;
    }
    match action {
        OfferAction::Reject => {
            model.downloads.remove(&transfer);
            Some(ShellOperation::RejectOffer(transfer))
        }
        OfferAction::ChooseFolder | OfferAction::UseDownloads => {
            session.state = TransferState::ChoosingDestination;
            Some(ShellOperation::PickFolder {
                transfer,
                use_downloads: action == OfferAction::UseDownloads,
            })
        }
    }
}

pub(super) fn select_destination(
    model: &mut Model,
    transfer: TransferKey,
    directory: Option<PathBuf>,
) -> Option<ShellOperation> {
    let session = model.downloads.get_mut(&transfer)?;
    if session.state != TransferState::ChoosingDestination {
        return None;
    }
    let Some(directory) = directory else {
        model.downloads.remove(&transfer);
        return Some(ShellOperation::RejectOffer(transfer));
    };
    session.state = TransferState::Downloading {
        received: 0,
        last_reported: Duration::ZERO,
    };
    Some(ShellOperation::AcceptOffer {
        transfer,
        directory,
        offer: session.offer.clone(),
    })
}

pub(super) fn progress(
    model: &mut Model,
    transfer: TransferKey,
    received: u64,
    elapsed: Duration,
) -> Option<ShellOperation> {
    let session = model.downloads.get_mut(&transfer)?;
    let TransferState::Downloading {
        received: previous,
        last_reported,
    } = &mut session.state
    else {
        return None;
    };
    if received <= *previous || received > session.total_bytes {
        return None;
    }
    *previous = received;
    if elapsed.saturating_sub(*last_reported) < Duration::from_millis(250) {
        return None;
    }
    *last_reported = elapsed;
    let percent = (u128::from(received) * 100 / u128::from(session.total_bytes)) as u8;
    Some(ShellOperation::UpdateProgressNotification { transfer, percent })
}

pub(super) fn finish(
    model: &mut Model,
    transfer: TransferKey,
    succeeded: bool,
) -> Option<ShellOperation> {
    let session = model.downloads.get(&transfer)?;
    if !matches!(session.state, TransferState::Downloading { .. }) {
        return None;
    }
    model.downloads.remove(&transfer);
    Some(ShellOperation::FinishNotification {
        transfer,
        succeeded,
    })
}
