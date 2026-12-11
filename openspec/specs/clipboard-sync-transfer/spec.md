# clipboard-sync-transfer Specification

## Purpose

Defines how clipboard content (text, images, and documents/files) is synchronized across devices, distinguishing between immediate inline clipboard synchronization and user-confirmed file transfers with interactive notifications and progress tracking.

## Requirements

### Requirement: Inline synchronization for text and small images
The system SHALL immediately transmit text and in-memory images smaller than the configured size threshold and place them directly into the receiving device's system clipboard.

#### Scenario: Copying text or a small image below threshold
- **WHEN** a user copies text or an image under the size threshold on an active host
- **THEN** the encrypted payload is sent to eligible peers and written directly to their system clipboard without prompting

#### Scenario: Loop prevention on received clipboard data
- **WHEN** the receiving device writes incoming synchronized content to its local system clipboard
- **THEN** the service marks that clipboard state as remote-originated and does not re-broadcast it back to peers

### Requirement: Linux clipboard backend and XDG Portal fallback
The system SHALL access the clipboard on Linux via X11 or Wayland `data-control` (`ext-data-control-v1` / `wlr-data-control`), and when running on a Wayland compositor without `data-control` support (such as GNOME Wayland), SHALL fall back to the XDG Clipboard Portal (`org.freedesktop.portal.Clipboard` bound to a `RemoteDesktop` session) with explicit user consent.

#### Scenario: Starting on GNOME Wayland without data-control
- **WHEN** `clex` starts on a Wayland session that does not expose `data-control` protocols
- **THEN** `clex` initiates an XDG `RemoteDesktop` + `Clipboard` portal session (persisting a restore token when permitted), requests user consent via the system portal dialog, and reads/writes clipboard events through the portal

### Requirement: Metadata offer and three-action notification for files and large images
The system SHALL send an encrypted metadata offer (file names and sizes) instead of inline data whenever the user copies file references/documents or an image meeting or exceeding the size threshold, and the receiver SHALL display a system notification with three actions: `"Отменить"`, `"Загрузить в..."`, and `"Загрузить"`.

#### Scenario: Receiving a file offer notification
- **WHEN** a peer receives a file or large-image offer containing metadata for one or more files
- **THEN** the system displays an interactive notification asking whether to download the specified file(s) with buttons `"Отменить"`, `"Загрузить в..."`, and `"Загрузить"`

#### Scenario: User cancels the file offer
- **WHEN** the user selects `"Отменить"` on the offer notification
- **THEN** the receiver sends a rejection message to the sender and no file data is transferred

#### Scenario: User chooses default download
- **WHEN** the user selects `"Загрузить"` on the offer notification
- **THEN** the receiver accepts the offer and streams the incoming file(s) into the user's default system `Downloads` directory

#### Scenario: User chooses custom destination folder
- **WHEN** the user selects `"Загрузить в..."` on the offer notification
- **THEN** the system opens a native OS folder selection dialog and, once a folder is chosen, accepts the offer and downloads the file(s) into that folder

### Requirement: Download progress notification
The system SHALL display and update download progress via system notifications while an accepted file transfer is downloading, using native notification progress bars where supported (Windows, Linux) and in-place text/percentage updates combined with published file progress (`NSProgress` for Finder/Dock) on macOS.

#### Scenario: Active file transfer progress update
- **WHEN** encrypted file chunks are being received and written to disk for an accepted offer
- **THEN** the system updates the download notification with the percentage and visual progress indicator (and publishes `NSProgress` on macOS for Finder/Dock)

#### Scenario: Completed file transfer
- **WHEN** all chunks of an accepted file transfer have been verified and written to the target directory
- **THEN** the progress notification (and any published `NSProgress` on macOS) updates to indicate completion
