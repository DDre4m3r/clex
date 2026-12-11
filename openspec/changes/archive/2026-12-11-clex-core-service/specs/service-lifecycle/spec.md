# Spec Delta

## Purpose

Defines the lifecycle management of the `clex` background service, including starting, stopping, pausing, and resuming clipboard synchronization through the CLI and the inverted Crux core state machine.

## ADDED Requirements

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
