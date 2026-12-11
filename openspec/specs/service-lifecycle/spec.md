# service-lifecycle Specification

## Purpose

Defines the lifecycle management of the `clex` background service, including starting, stopping, pausing, and resuming clipboard synchronization through the CLI and the inverted Crux core state machine.

## Requirements

### Requirement: Active service synchronization gate
The system SHALL capture and transmit clipboard changes only while the `clex` service is running and in the active (unpaused) state.

#### Scenario: Clipboard changed while service is active
- **WHEN** the `clex` service is running in the active state and the user copies allowed content
- **THEN** the system processes the clipboard event for transmission to eligible peers

#### Scenario: Clipboard changed while service is stopped
- **WHEN** the `clex` service is not running and the user copies content
- **THEN** no clipboard data is captured or transmitted

### Requirement: Pause and resume controls
The system SHALL allow the user to pause and resume clipboard synchronization via CLI commands without terminating peer connections or the background process.

#### Scenario: Pausing synchronization via CLI
- **WHEN** the user runs `clex pause` while the service is running
- **THEN** the service transitions to the paused state and ignores subsequent local clipboard changes and incoming sync payloads

#### Scenario: Resuming synchronization via CLI
- **WHEN** the user runs `clex resume` while the service is paused
- **THEN** the service transitions back to the active state and resumes processing clipboard changes

### Requirement: Service status reporting
The system SHALL report the current operational state (running, paused, or stopped) and connected peer count when queried via the CLI.

#### Scenario: Querying status while paused
- **WHEN** the user runs `clex status` while the service is paused
- **THEN** the CLI outputs that the service is running in the paused state along with configured peers

### Requirement: Automatic macOS daemon bundle generation for CLI installs
The system SHALL automatically materialize and sign a background application bundle (`Clex.app`) containing the embedded icon (`clex/macos/icon.icns`) in the user's application support/config directory when spawning the background daemon on macOS, allowing `clex` installed as a standalone CLI binary (`cargo install`) to use native macOS notifications without manual `.app` packaging or `PATH` setup.

#### Scenario: Starting the daemon on macOS from a cargo-installed binary
- **WHEN** the user runs `clex start` or `clex connect` on macOS from a standalone CLI binary
- **THEN** `clex` creates or updates `Clex.app` with `Info.plist` (`LSUIElement = true`) and `icon.icns`, and launches the background daemon from inside `Clex.app`

### Requirement: Interactive peer connection prompt on service start
The system SHALL present an interactive terminal multi-select checklist (`Space` to toggle, `Enter` to confirm) of saved peers and a `"+ Новое устройство..."` option when `clex start` is invoked in an interactive terminal.

#### Scenario: Starting service and selecting saved peers to connect
- **WHEN** the user runs `clex start` and selects one or more saved peers in the multi-select list
- **THEN** the daemon starts and activates connections to the selected peers

#### Scenario: Starting service and choosing to connect a new device
- **WHEN** the user runs `clex start` and selects `"+ Новое устройство..."` in the multi-select list
- **THEN** the daemon starts and immediately initiates the new device pairing and connection flow
