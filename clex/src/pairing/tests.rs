use std::net::{TcpListener, TcpStream};

use crate::crypto::generate_identity;

use super::*;

#[test]
fn pairing_authenticates_keys_and_hostnames_with_the_same_code() {
    let code = generate_code().unwrap();
    assert_eq!(code.len(), 6);
    let (join, host) = pair(&code, &code, false);
    assert_eq!(join.unwrap(), "Bob");
    assert_eq!(host.unwrap(), "Alice");
}

fn pair(
    join_code: &str,
    host_code: &str,
    wrong_advertised_key: bool,
) -> (io::Result<String>, io::Result<String>) {
    let alice = generate_identity().unwrap();
    let bob = generate_identity().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let expected = if wrong_advertised_key {
        generate_identity().unwrap().verifying_key()
    } else {
        bob.verifying_key()
    };
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let (socket, _) = listener.accept().unwrap();
            handshake(socket, &bob, "Bob", host_code, PairingRole::Host).map(|(key, name)| {
                assert_eq!(key, alice.verifying_key());
                name
            })
        });
        let result = handshake(
            TcpStream::connect(address).unwrap(),
            &alice,
            "Alice",
            join_code,
            PairingRole::Joiner {
                expected: expected.to_bytes(),
            },
        )
        .map(|(key, name)| {
            assert_eq!(key, bob.verifying_key());
            name
        });
        (result, server.join().unwrap())
    })
}

#[test]
fn legacy_peer_can_be_disconnected_and_reconnected_by_name() {
    let directory = tempfile::tempdir().unwrap();
    let id = generate_identity().unwrap().verifying_key().to_bytes();
    let path = directory.path().join(format!("{}.json", hex::encode(id)));
    fs::write(&path, serde_json::to_vec(&PeerMode::SendOnly).unwrap()).unwrap();
    let expected = PeerRecord {
        name: hex::encode(&id[..6]),
        mode: PeerMode::SendOnly,
        connected: true,
    };
    assert_eq!(load_peers(directory.path()).unwrap()[&id], expected);

    set_connected(directory.path(), &expected.name, false).unwrap();
    let stored: PeerRecord = serde_json::from_reader(File::open(path).unwrap()).unwrap();
    assert_eq!(
        stored,
        PeerRecord {
            connected: false,
            ..expected.clone()
        }
    );

    set_connected(directory.path(), &expected.name, true).unwrap();
    assert_eq!(load_peers(directory.path()).unwrap()[&id], expected);
}

#[test]
fn duplicate_names_are_rejected_without_overwriting_the_first_peer() {
    let directory = tempfile::tempdir().unwrap();
    let first = generate_identity().unwrap().verifying_key();
    let second = generate_identity().unwrap().verifying_key();
    let record = PeerRecord {
        name: "MacBook".into(),
        mode: PeerMode::Bidirectional,
        connected: true,
    };
    save_peer(directory.path(), first, &record).unwrap();
    let error = save_peer(directory.path(), second, &record).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
    let peers = load_peers(directory.path()).unwrap();
    assert_eq!(peers, BTreeMap::from([(first.to_bytes(), record)]));
}

#[test]
fn different_codes_prevent_both_devices_from_pairing() {
    let (join, host) = pair("123456", "123457", false);
    assert_eq!(join.unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(host.unwrap_err().kind(), ErrorKind::PermissionDenied);
}

#[test]
fn pairing_rejects_an_identity_different_from_the_advertisement() {
    let (join, host) = pair("123456", "123456", true);
    assert_eq!(join.unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert!(host.is_err());
}
