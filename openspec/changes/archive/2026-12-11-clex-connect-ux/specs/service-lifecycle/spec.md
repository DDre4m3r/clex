# Spec Delta

## ADDED Requirements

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
