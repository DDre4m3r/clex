use super::*;

fn identities() -> (SigningKey, SigningKey) {
    (generate_identity().unwrap(), generate_identity().unwrap())
}

#[test]
fn persists_a_single_identity_and_rejects_invalid_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("identity");
    let keys: Vec<_> = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| load_or_create_identity(&path).unwrap().verifying_key()))
            .collect();
        writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect()
    });
    assert!(keys.iter().all(|key| *key == keys[0]));
    assert_eq!(
        load_or_create_identity(&path).unwrap().verifying_key(),
        keys[0]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    std::fs::write(&path, b"incomplete").unwrap();
    assert!(load_or_create_identity(&path).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"incomplete");
}

#[test]
fn round_trip_in_both_directions_rejects_tampering_and_replay() {
    let (alice, bob) = identities();
    let (pending, hello) = initiate(&alice, bob.verifying_key()).unwrap();
    let (mut receiver, reply) = respond(&bob, alice.verifying_key(), hello).unwrap();
    let mut sender = pending.complete(reply).unwrap();

    let frame = sender.seal(b"clipboard inline", b"frame length").unwrap();
    let mut damaged = frame.clone();
    damaged[0] ^= 1;
    assert!(receiver.open(&damaged, b"frame length").is_err());
    assert!(receiver.open(&frame, b"other length").is_err());
    assert_eq!(
        receiver.open(&frame, b"frame length").unwrap(),
        b"clipboard inline"
    );
    assert!(receiver.open(&frame, b"frame length").is_err());

    let chunk = vec![42; 64 * 1024];
    let frame = sender.seal(&chunk, b"chunk").unwrap();
    assert_eq!(receiver.open(&frame, b"chunk").unwrap(), chunk);
    let response = receiver.seal(b"accept", b"").unwrap();
    assert_eq!(sender.open(&response, b"").unwrap(), b"accept");
}

#[test]
fn refuses_substituted_identities_ephemeral_keys_and_signatures() {
    let (alice, bob) = identities();
    let impostor = generate_identity().unwrap();
    let (pending, hello) = initiate(&alice, bob.verifying_key()).unwrap();
    assert!(respond(&bob, impostor.verifying_key(), hello).is_err());
    assert!(respond(&impostor, alice.verifying_key(), hello).is_err());
    let mut damaged = hello;
    damaged.ephemeral[0] ^= 1;
    assert!(respond(&bob, alice.verifying_key(), damaged).is_err());
    let (_, mut reply) = respond(&bob, alice.verifying_key(), hello).unwrap();
    reply.signature[0] ^= 1;
    assert!(pending.complete(reply).is_err());
}

#[test]
fn rejects_a_signed_non_contributory_ephemeral_key() {
    let (alice, bob) = identities();
    let ephemeral = [0; 32];
    let signature = alice.sign(&hello_transcript(
        alice.verifying_key(),
        bob.verifying_key(),
        ephemeral,
    ));
    let hello = HandshakeMessage {
        ephemeral,
        signature: signature.to_bytes(),
    };
    assert!(respond(&bob, alice.verifying_key(), hello).is_err());
}

#[test]
fn static_keys_and_recorded_transcript_cannot_open_an_old_session() {
    let (alice, bob) = identities();
    let (pending, hello) = initiate(&alice, bob.verifying_key()).unwrap();
    let (_, reply) = respond(&bob, alice.verifying_key(), hello).unwrap();
    let mut sender = pending.complete(reply).unwrap();
    let ciphertext = sender.seal(b"past clipboard", b"").unwrap();

    // A recorder gets the old public keys and later obtains both identity seeds.
    let compromised_alice = SigningKey::from_bytes(&alice.to_bytes());
    let compromised_bob = SigningKey::from_bytes(&bob.to_bytes());
    let (_, fresh_hello) = initiate(&compromised_alice, compromised_bob.verifying_key()).unwrap();
    let (mut fresh_receiver, _) = respond(
        &compromised_bob,
        compromised_alice.verifying_key(),
        fresh_hello,
    )
    .unwrap();
    assert!(fresh_receiver.open(&ciphertext, b"").is_err());

    let transcript = reply_transcript(
        alice.verifying_key(),
        bob.verifying_key(),
        hello.ephemeral,
        reply.ephemeral,
    );
    for substitute in [alice.to_bytes(), bob.to_bytes()] {
        let mut candidate = Session::from_secret(&substitute, &transcript, false);
        assert!(candidate.open(&ciphertext, b"").is_err());
    }
}
