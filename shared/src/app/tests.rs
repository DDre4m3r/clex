use crate::{BlacklistRule, FileMeta, LocalFile, OfferAction};
use std::{path::PathBuf, time::Duration};

use crux_core::Core;

use super::*;
fn content_hash(content: &InlineContent) -> ContentHash {
    use sha2::{Digest, Sha256};
    let (tag, bytes) = match content {
        InlineContent::Text(text) => (0, text.as_bytes()),
        InlineContent::Png(png) => (1, png.as_slice()),
    };
    Sha256::new()
        .chain_update([tag])
        .chain_update(bytes)
        .finalize()
        .into()
}

const BOTH: PeerId = [1; 32];
const SEND: PeerId = [2; 32];
const RECEIVE: PeerId = [3; 32];
const UNKNOWN: PeerId = [4; 32];
const ID: TransferId = [1; 16];

fn core() -> Core<Application> {
    let core = Core::new();
    core.process_event(Event::Configure {
        peers: [
            (BOTH, PeerMode::Bidirectional),
            (SEND, PeerMode::SendOnly),
            (RECEIVE, PeerMode::ReceiveOnly),
        ]
        .into(),
        blacklist: vec![
            BlacklistRule::Name("KeePassXC".into()),
            BlacklistRule::BundleId("com.example.secrets".into()),
        ],
        threshold_bytes: 4,
    });
    core
}

fn effects(core: &Core<Application>, event: Event) -> Vec<ShellOperation> {
    core.process_event(event)
        .into_iter()
        .map(|effect| match effect {
            Effect::Shell(request) => request.operation,
        })
        .collect()
}

fn local(content: InlineContent, source: Option<ClipboardSource>) -> Event {
    Event::LocalClipboard {
        source,
        content: ClipboardContent::Inline(content),
        transfer_id: ID,
    }
}

fn remote(peer: PeerId, content: InlineContent) -> Event {
    Event::RemoteClipboard {
        peer,
        hash: content_hash(&content),
        content,
    }
}

fn file() -> FileMeta {
    FileMeta {
        name: "test.txt".into(),
        size: 10,
        sha256: [1; 32],
    }
}

fn offer() -> FileOffer {
    FileOffer {
        id: ID,
        files: vec![file()],
    }
}

#[test]
fn clipboard_gates_pause_blacklist_and_peer_directions() {
    let core = core();
    let content = InlineContent::Text("abc".into());

    core.process_event(Event::Pause);
    assert_eq!(core.view().state, ServiceState::Paused);
    assert!(effects(&core, local(content.clone(), Some(known_source()))).is_empty());
    assert!(effects(&core, remote(BOTH, content.clone())).is_empty());
    assert!(
        effects(
            &core,
            Event::RemoteOffer {
                peer: BOTH,
                offer: offer()
            }
        )
        .is_empty()
    );

    core.process_event(Event::Resume);
    for (name, bundle_id) in [("keepassxc", None), ("Other", Some("com.example.secrets"))] {
        assert!(
            effects(
                &core,
                local(
                    content.clone(),
                    Some(ClipboardSource {
                        name: name.into(),
                        bundle_id: bundle_id.map(Into::into),
                    })
                ),
            )
            .is_empty()
        );
    }
    for peer in [SEND, UNKNOWN] {
        assert!(effects(&core, remote(peer, content.clone())).is_empty());
        assert!(
            effects(
                &core,
                Event::RemoteOffer {
                    peer,
                    offer: offer()
                }
            )
            .is_empty()
        );
    }
    assert_eq!(
        effects(&core, local(content.clone(), Some(known_source()))),
        vec![ShellOperation::SendInline {
            peers: vec![BOTH, SEND],
            hash: content_hash(&content),
            content
        }],
    );
}

#[test]
fn clipboard_rejects_bad_hash_and_deduplicates_local_and_remote_echoes() {
    let core = core();
    let content = InlineContent::Text("abc".into());
    assert!(
        effects(
            &core,
            Event::RemoteClipboard {
                peer: RECEIVE,
                content: content.clone(),
                hash: [0; 32],
            }
        )
        .is_empty()
    );
    assert_eq!(
        effects(&core, remote(RECEIVE, content.clone())),
        vec![ShellOperation::WriteClipboard(content.clone())],
    );
    assert!(effects(&core, local(content.clone(), Some(known_source()))).is_empty());
    assert!(effects(&core, remote(BOTH, content.clone())).is_empty());

    let image = InlineContent::Png(b"abc".to_vec());
    assert!(matches!(
        effects(&core, local(image.clone(), Some(known_source()))).as_slice(),
        [ShellOperation::SendInline { .. }]
    ));
    assert!(effects(&core, local(image, Some(known_source()))).is_empty());
    assert!(matches!(
        effects(&core, local(content, Some(known_source()))).as_slice(),
        [ShellOperation::SendInline { .. }]
    ));
}

#[test]
fn exact_threshold_and_file_references_send_offers_once() {
    let core = core();
    for content in [
        InlineContent::Text("abcd".into()),
        InlineContent::Png(vec![0; 4]),
    ] {
        let [
            ShellOperation::SendOffer {
                peers,
                offer,
                source,
            },
        ]: [ShellOperation; 1] = effects(&core, local(content.clone(), Some(known_source())))
            .try_into()
            .unwrap()
        else {
            panic!("expected an offer");
        };
        assert_eq!(peers, [BOTH, SEND]);
        assert_eq!(offer.id, ID);
        assert_eq!(offer.files[0].size, 4);
        assert_eq!(source, TransferSource::Inline(content.clone()));
        assert!(effects(&core, local(content, Some(known_source()))).is_empty());
    }

    let files = vec![LocalFile {
        path: "test.txt".into(),
        meta: file(),
    }];
    let event = || Event::LocalClipboard {
        source: Some(known_source()),
        content: ClipboardContent::Files(files.clone()),
        transfer_id: ID,
    };
    assert_eq!(
        effects(&core, event()),
        vec![ShellOperation::SendOffer {
            peers: vec![BOTH, SEND],
            offer: offer(),
            source: TransferSource::Files(files.clone())
        }],
    );
    assert!(effects(&core, event()).is_empty());
}

#[test]
fn offers_require_approval_and_throttle_progress_until_verified_completion() {
    let core = core();
    let transfer = TransferKey {
        peer: RECEIVE,
        id: ID,
    };
    let other = TransferKey { peer: BOTH, id: ID };
    let receive = |peer| Event::RemoteOffer {
        peer,
        offer: offer(),
    };
    let action = |transfer, action| Event::OfferAction { transfer, action };
    let select = |directory| Event::DestinationSelected {
        transfer,
        directory,
    };
    let progress = |received, ms| Event::DownloadProgress {
        transfer,
        received,
        elapsed: Duration::from_millis(ms),
    };
    let finish = |succeeded| Event::DownloadFinished {
        transfer,
        succeeded,
    };

    assert_eq!(
        effects(&core, receive(RECEIVE)),
        vec![ShellOperation::ShowOfferNotification {
            transfer,
            offer: offer()
        }]
    );
    assert!(effects(&core, receive(RECEIVE)).is_empty());
    assert!(effects(&core, select(Some("ignored".into()))).is_empty());
    assert!(effects(&core, progress(1, 250)).is_empty());
    assert!(effects(&core, finish(true)).is_empty());

    effects(&core, receive(BOTH));
    assert_eq!(
        effects(&core, action(other, OfferAction::Reject)),
        vec![ShellOperation::RejectOffer(other)]
    );
    assert!(effects(&core, action(other, OfferAction::Reject)).is_empty());
    assert_eq!(
        effects(&core, action(transfer, OfferAction::ChooseFolder)),
        vec![ShellOperation::PickFolder {
            transfer,
            use_downloads: false
        }]
    );
    assert!(effects(&core, action(transfer, OfferAction::UseDownloads)).is_empty());
    let directory = PathBuf::from("chosen");
    assert_eq!(
        effects(&core, select(Some(directory.clone()))),
        vec![ShellOperation::AcceptOffer {
            transfer,
            directory,
            offer: offer()
        }]
    );
    assert!(effects(&core, select(None)).is_empty());
    assert!(effects(&core, progress(1, 249)).is_empty());
    assert_eq!(
        effects(&core, progress(3, 250)),
        vec![ShellOperation::UpdateProgressNotification {
            transfer,
            percent: 30
        }]
    );
    assert!(effects(&core, progress(8, 499)).is_empty());
    assert!(effects(&core, progress(6, 500)).is_empty());
    assert_eq!(
        effects(&core, progress(10, 500)),
        vec![ShellOperation::UpdateProgressNotification {
            transfer,
            percent: 100
        }]
    );
    assert_eq!(
        effects(&core, finish(true)),
        vec![ShellOperation::FinishNotification {
            transfer,
            succeeded: true
        }]
    );
    assert!(effects(&core, finish(true)).is_empty());
}

#[test]
fn default_destination_and_cancelled_picker() {
    let core = core();
    let transfer = TransferKey { peer: BOTH, id: ID };
    effects(
        &core,
        Event::RemoteOffer {
            peer: BOTH,
            offer: offer(),
        },
    );
    assert_eq!(
        effects(
            &core,
            Event::OfferAction {
                transfer,
                action: OfferAction::UseDownloads
            }
        ),
        vec![ShellOperation::PickFolder {
            transfer,
            use_downloads: true
        }]
    );
    assert_eq!(
        effects(
            &core,
            Event::DestinationSelected {
                transfer,
                directory: None
            }
        ),
        vec![ShellOperation::RejectOffer(transfer)]
    );
    assert!(
        effects(
            &core,
            Event::DestinationSelected {
                transfer,
                directory: Some("Downloads".into())
            }
        )
        .is_empty()
    );
}

fn known_source() -> ClipboardSource {
    ClipboardSource {
        name: "TextEdit".into(),
        bundle_id: Some("com.apple.TextEdit".into()),
    }
}

#[test]
fn unknown_source_with_active_blacklist_is_ignored() {
    let core = core();
    let content = InlineContent::Text("abc".into());
    assert!(effects(&core, local(content.clone(), None)).is_empty());
    assert!(matches!(
        effects(&core, local(content, Some(known_source()))).as_slice(),
        [ShellOperation::SendInline { .. }]
    ));
}
