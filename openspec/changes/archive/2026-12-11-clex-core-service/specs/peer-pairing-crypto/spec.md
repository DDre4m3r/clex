# Spec Delta

## Purpose

Covers local P2P peer discovery, CLI-driven initial pairing, configurable synchronization direction modes, and asymmetric encryption of every clipboard and file payload transmitted between devices.

## ADDED Requirements

### Requirement: Local P2P discovery and CLI pairing
The system SHALL discover peers on the local network and establish trusted asymmetric key associations through an interactive CLI pairing flow on first connection.

#### Scenario: First-time pairing between two devices via CLI
- **WHEN** a user initiates pairing via `clex pair` on one device and confirms the verification code on the peer device via CLI
- **THEN** both devices exchange and store each other's public keys as trusted peers

#### Scenario: Rejecting unverified or unknown peers
- **WHEN** an unpaired device attempts to send a synchronization payload or file offer
- **THEN** the receiving service rejects the payload without modifying the clipboard or showing a user notification

### Requirement: Asymmetric encryption per transmission
The system SHALL encrypt every outgoing clipboard payload, file offer, and file chunk using the recipient peer's asymmetric public key (via ephemeral key agreement and authenticated encryption) and verify the sender's identity upon receipt.

#### Scenario: Encrypted transmission to a trusted peer
- **WHEN** the active service sends clipboard content or a file offer to a paired peer
- **THEN** the payload is encrypted for that peer's public key and authenticated with the sender's key before leaving the host

#### Scenario: Tampered or invalid ciphertext received
- **WHEN** a receiving peer fails to authenticate or decrypt an incoming packet
- **THEN** the packet is discarded and an error is logged without applying the data

### Requirement: Configurable synchronization direction
The system SHALL support bidirectional synchronization by default for each paired peer and allow configuring one-way modes (`send-only` or `receive-only`).

#### Scenario: Default bidirectional mode
- **WHEN** two peers complete pairing without specifying a custom direction mode
- **THEN** the link defaults to `bidirectional`, allowing both sending and receiving between the peers

#### Scenario: Send-only peer configuration
- **WHEN** a peer is configured with `send-only` mode on the local host
- **THEN** the local host transmits local clipboard updates to that peer but ignores incoming clipboard updates and file offers from that peer

#### Scenario: Receive-only peer configuration
- **WHEN** a peer is configured with `receive-only` mode on the local host
- **THEN** the local host accepts incoming clipboard updates and file offers from that peer but does not transmit local clipboard changes to it
