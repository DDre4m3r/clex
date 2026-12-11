# peer-pairing-crypto Specification

## Purpose

Covers local P2P peer discovery, CLI-driven initial pairing, configurable synchronization direction modes, and asymmetric encryption of every clipboard and file payload transmitted between devices.

## Requirements

### Requirement: Local P2P discovery and CLI pairing
The system SHALL discover peers on the local network via mDNS (without requiring users to copy hex peer IDs), establish trusted asymmetric key associations through `clex connect` where one device generates and displays a 6-digit verification code and the second device prompts the user to enter that code, and prompt both users to confirm or customize a human-readable peer name pre-filled with the peer's system hostname.

#### Scenario: First-time pairing between two devices via CLI
- **WHEN** a user selects a new device in `clex connect` on the first device (which generates and displays a 6-digit verification code) and enters that code in `clex connect` on the peer device via CLI
- **THEN** both devices verify the code, prompt for a human-readable device name with an auto-suggested hostname default, store each other's public keys and chosen names as trusted peers, and activate the connection

#### Scenario: Selecting among multiple waiting devices on the network
- **WHEN** multiple devices are concurrently advertising a pending new-device connection on the local network
- **THEN** `clex connect` presents the advertised hostnames so the user can choose which waiting device to enter the code for

#### Scenario: Rejecting unverified or unknown peers
- **WHEN** an unpaired or disconnected device attempts to send a synchronization payload or file offer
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

### Requirement: Peer connect and disconnect lifecycle management
The system SHALL provide `clex connect` and `clex disconnect` CLI commands to activate or deactivate synchronization with saved peers (automatically starting the background daemon on `clex connect` if it is stopped), and SHALL maintain an active P2P session with enabled peers that are online.

#### Scenario: Running clex connect without a peer name
- **WHEN** the user runs `clex connect` without specifying a peer name
- **THEN** `clex` ensures the daemon is running, displays an interactive multi-select list of saved peers alongside `"+ Новое устройство..."` (or starts new-device pairing directly if no saved peers exist), and connects the chosen peers

#### Scenario: Running clex connect with a saved peer name
- **WHEN** the user runs `clex connect <name>` for an existing saved peer
- **THEN** `clex` ensures the daemon is running, marks that peer as connected, and establishes a live P2P session with the peer when reachable on the local network

#### Scenario: Disconnecting a peer via clex disconnect
- **WHEN** the user runs `clex disconnect <name>` (or selects active peers via interactive multi-select in `clex disconnect`)
- **THEN** the service closes the active connection to the selected peer(s) and marks them disconnected while preserving their saved keys and human-readable names for future reconnection
