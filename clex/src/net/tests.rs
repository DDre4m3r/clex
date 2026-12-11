use std::{fs, net::TcpListener};

use crate::crypto::generate_identity;
use sha2::{Digest, Sha256};
use shared::{FileMeta, LocalFile, TransferSource};

use super::files::{CHUNK_BYTES, destinations};

use super::*;

fn exercise(expected_hash_valid: bool) {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("received");
    fs::create_dir(&output).unwrap();
    let bytes = vec![19; 2 * CHUNK_BYTES + 13];
    let path = dir.path().join("original.bin");
    fs::write(&path, &bytes).unwrap();
    let mut meta = FileMeta {
        name: "transfer.bin".into(),
        size: bytes.len() as u64,
        sha256: Sha256::digest(&bytes).into(),
    };
    if !expected_hash_valid {
        meta.sha256[0] ^= 1;
    }
    let offer = FileOffer {
        id: [7; 16],
        files: vec![meta.clone()],
    };
    let source = TransferSource::Files(vec![LocalFile { path, meta }]);
    let alice = generate_identity().unwrap();
    let bob = generate_identity().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();

    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let (socket, _) = listener.accept().unwrap();
            let (peer, mut channel) =
                Channel::accept(socket, &bob, |id| id == alice.verifying_key().to_bytes()).unwrap();
            assert_eq!(peer, alice.verifying_key().to_bytes());
            let offer_msg = channel.receive_control(1 << 20).unwrap();
            assert_eq!(offer_msg, Control::FileOffer(offer.clone()));
            channel
                .send_control(&Control::FileReject(offer.id))
                .unwrap();
            let (socket, _) = listener.accept().unwrap();
            let (_, mut channel) =
                Channel::accept(socket, &bob, |id| id == alice.verifying_key().to_bytes()).unwrap();
            let msg = channel.receive_control(1 << 20).unwrap();
            let content = InlineContent::Text("ping".into());
            assert_eq!(
                msg,
                Control::Inline {
                    hash: content.hash(),
                    content
                }
            );
            channel
                .send_control(&Control::FileAccept(offer.id))
                .unwrap();
            let mut progress = Vec::new();
            let result = channel.receive_files(&offer, &output, |bytes, _| progress.push(bytes));
            assert_eq!(result.is_ok(), expected_hash_valid);
            assert_eq!(
                progress,
                [
                    CHUNK_BYTES as u64,
                    2 * CHUNK_BYTES as u64,
                    bytes.len() as u64
                ]
            );
            if expected_hash_valid {
                assert_eq!(fs::read(output.join("transfer.bin")).unwrap(), bytes);
            } else {
                assert_eq!(fs::read_dir(&output).unwrap().count(), 0);
            }
        });
        let mut channel = Channel::connect(
            TcpStream::connect(address).unwrap(),
            &alice,
            bob.verifying_key(),
        )
        .unwrap();
        channel
            .send_control(&Control::FileOffer(offer.clone()))
            .unwrap();
        assert_eq!(
            channel.receive_control(1 << 20).unwrap(),
            Control::FileReject(offer.id)
        );
        let mut channel = Channel::connect(
            TcpStream::connect(address).unwrap(),
            &alice,
            bob.verifying_key(),
        )
        .unwrap();
        let content = InlineContent::Text("ping".into());
        channel
            .send_control(&Control::Inline {
                hash: content.hash(),
                content,
            })
            .unwrap();
        assert_eq!(
            channel.receive_control(1 << 20).unwrap(),
            Control::FileAccept(offer.id)
        );
        let result = channel.send_files(&offer, &source);
        assert_eq!(result.is_ok(), expected_hash_valid);
        drop(channel);
        server.join().unwrap();
    });
}

#[test]
fn encrypted_control_messages_and_file_chunks_round_trip() {
    exercise(true);
}

#[test]
fn hash_mismatch_leaves_no_downloaded_file() {
    exercise(false);
}

#[test]
fn rejects_traversal_duplicates_and_existing_files_before_download() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("existing"), b"keep").unwrap();
    for names in [vec!["../escape"], vec!["a", "a"], vec!["existing"]] {
        let offer = FileOffer {
            id: [7; 16],
            files: names
                .into_iter()
                .map(|name| FileMeta {
                    name: name.into(),
                    size: 0,
                    sha256: Sha256::digest([]).into(),
                })
                .collect(),
        };
        assert!(destinations(dir.path(), &offer).is_err());
    }
    assert_eq!(std::fs::read(dir.path().join("existing")).unwrap(), b"keep");
}
