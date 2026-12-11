# app-blacklist Specification

## Purpose

Prevents sensitive clipboard data from being captured or transmitted when copied from blacklisted applications, and provides platform-aware CLI commands with interactive multi-select to manage the blacklist.

## Requirements

### Requirement: Source application filtering against blacklist
The system SHALL identify the source application or process for a clipboard change (using `NSWorkspace.frontmostApplication` on macOS alongside `org.nspasteboard.ConcealedType` inspection) and ignore the clipboard event if the source matches any blacklist entry, is marked concealed, or cannot be determined when the blacklist is active.

#### Scenario: Copying from a blacklisted application
- **WHEN** the user copies data while a blacklisted application or process is the clipboard source
- **THEN** `clex` does not capture, encrypt, or transmit the clipboard data to any peer

#### Scenario: Copying concealed data or with an unidentifiable source
- **WHEN** a clipboard entry carries `org.nspasteboard.ConcealedType` or the source application cannot be identified while blacklist filtering is active
- **THEN** `clex` ignores the clipboard entry and does not transmit it

#### Scenario: Copying from a non-blacklisted application
- **WHEN** the user copies non-concealed data from an identified application that does not match any blacklist entry
- **THEN** `clex` proceeds with normal clipboard synchronization

### Requirement: Case-insensitive substring search and interactive multi-select in CLI
The system SHALL search applications by name on macOS (by default) and by process name on Windows and Linux using case-insensitive substring matching when running `clex blacklist add <query>`, and present an interactive terminal multi-select list (`Space` to toggle, `Enter` to confirm) when multiple candidates match.

#### Scenario: Multiple applications match the search query
- **WHEN** the user runs `clex blacklist add code` and multiple applications or processes match `"code"` case-insensitively
- **THEN** the CLI displays an interactive checklist where the user toggles items with `Space` and confirms selection with `Enter`, adding all selected items to the blacklist

#### Scenario: Single application matches the search query
- **WHEN** the user runs `clex blacklist add keepassxc` and exactly one candidate matches
- **THEN** the matching application or process is added to the blacklist

### Requirement: Explicit macOS Bundle ID blacklist rule
The system SHALL support adding an application to the blacklist by exact macOS Bundle ID when the `--bundle <bundleId>` flag is provided.

#### Scenario: Adding a macOS application by bundle identifier
- **WHEN** the user runs `clex blacklist add --bundle com.1password.1password` on macOS
- **THEN** the system adds the exact bundle ID `com.1password.1password` to the blacklist without running substring search
