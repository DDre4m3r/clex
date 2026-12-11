<p align="center">
  <img src="./assets/readme/hero.svg" width="100%" alt="Clex — encrypted peer-to-peer clipboard and file synchronization over local networks with SPAKE2 pairing and native file transfer notifications">
</p>

**Clex** synchronizes clipboard text, images, and files directly between trusted devices on the same local network (`_clex._tcp.local.`). It runs as a single lightweight Rust binary on **macOS**, **Linux**, and **Windows** without cloud relays, external accounts, or background bloat.

---

## Why Clex Is Different

- **Zero-Hex SPAKE2 Pairing:** Devices discover each other over mDNS (`_clex._tcp.local.`). Pairing uses a 6-digit verification code (`SPAKE2` over P-256) to authenticate long-term `Ed25519` keys and auto-fill human-readable device names.
- **Per-Transfer Forward Secrecy:** Every clipboard sync, file offer, and stream negotiates fresh one-time `X25519` ephemeral keys signed by both peers' `Ed25519` identities, deriving `ChaCha20-Poly1305` session keys via `HKDF-BLAKE3`.
- **Smart Inline vs. Confirmed File Offers:** Text and images below the threshold (`5 MiB` by default, configurable up to `64 MiB`) appear in peer clipboards immediately. Files copied in your file manager—or large images—trigger a native 3-action notification (**Отменить** / **Загрузить в...** / **Загрузить**) with live download progress and end-to-end SHA-256 verification.
- **Fail-Closed Source & Secret Filtering:** Password manager entries marked with `org.nspasteboard.ConcealedType` are never read. When application blacklist rules are active, Clex identifies the source application/process before reading the clipboard and blocks capture if the source matches or cannot be verified.
- **Inverted Crux Core (`clex-core`):** The synchronization state machine, echo-loop prevention, directional routing (`bidirectional`, `send-only`, `receive-only`), and transfer lifecycle live in a deterministic, platform-independent `crux_core` crate (`shared/`).

<p align="center">
  <img src="./assets/readme/workflow.svg" width="100%" alt="Clex four-stage pipeline: Source and Concealed guard, Crux core 5 MiB routing split, signed ephemeral X25519 + ChaCha20-Poly1305 stream, and instant clipboard or verified file delivery">
</p>

---

## Quick Start

### 1. Install

Requires **Rust 1.93+**. Install from crates.io:

```sh
cargo install --locked clex-sync
```

Or build and install directly from a local checkout:

```sh
cargo install --locked --path clex
```

### 2. Pair Two Devices on Your LAN

Run `clex connect` in an interactive terminal on both machines:

```sh
# On Device A (displays a 6-digit SPAKE2 verification code):
clex connect

# On Device B (selects the waiting device and enters the 6-digit code):
clex connect
```

1. Select **`+ Новое устройство...`** (`Space` to toggle, `Enter` to confirm) if you already have saved peers.
2. Enter the 6-digit verification code shown on the first device.
3. Confirm or customize the suggested hostname on each machine.

Use `--mode` when pairing if you want one-way synchronization on the current device:

```sh
clex connect --mode send-only
clex connect --mode receive-only
```

---

## CLI Reference

| Command | Description |
| :--- | :--- |
| `clex start` | Starts the background daemon. In an interactive terminal, prompts which saved devices to connect (or pair a new one). |
| `clex connect [name]` | Starts the daemon if stopped and connects a saved peer by name, or opens the interactive device & pairing menu. |
| `clex disconnect [name]` | Closes active synchronization with a peer (or via interactive checklist) while retaining its trusted keys. |
| `clex peers` | Lists all saved devices, their online/offline status, and sync direction (`bidirectional`, `send-only`, `receive-only`). |
| `clex status` | Prints daemon operational state (`running`, `paused`, or `stopped`) and connected/configured peer counts. |
| `clex pause` / `clex resume` | Temporarily suspends or resumes clipboard capture and incoming sync without dropping peer connections. |
| `clex stop` | Gracefully stops the background daemon. |
| `clex blacklist add <query>` | Searches running/installed apps case-insensitively and opens an interactive multi-select checklist to exclude them. |
| `clex blacklist add --bundle <id>` | *(macOS only)* Excludes an exact application bundle identifier (e.g. `com.1password.1password`). |
| `clex blacklist list` | Lists all configured application and bundle ID exclusion rules. |
| `clex blacklist remove <rule>` | Removes a saved exclusion rule (supports `--bundle <id>` on macOS). |

---

## Platform Integration & Configuration

| Platform | Clipboard & Source Detection | Notifications & File Dialogs |
| :--- | :--- | :--- |
| **macOS** | `NSPasteboard`, `org.nspasteboard.ConcealedType` inspection, `NSWorkspace.frontmostApplication` (Name & Bundle ID). | Auto-generates and ad-hoc signs a background `Clex.app` (`LSUIElement`) for native `UNUserNotificationCenter` actions, `NSOpenPanel`, and Finder/Dock `NSProgress`. |
| **Linux** | X11 (`XFixes` + `_NET_WM_PID`), Wayland (`ext-data-control-v1` / `wlr-data-control`), or XDG `RemoteDesktop` + `Clipboard` Portal fallback (GNOME Wayland). | D-Bus `org.freedesktop.Notifications` with interactive action buttons & progress hints, plus XDG `FileChooser` Portal. |
| **Windows** | Win32 clipboard sequence tracking with self-write loop marker and `GetClipboardOwner` process inspection. | Native Windows Toast notifications (`win32_notif`) with progress bars and folder picker dialog (`rfd`). |

### Configuration Directory

Clex stores its identity keypair, trusted peers, local IPC endpoint, and `settings.json` in the standard OS configuration directory (`dev.ddre4m.clex`):

- **macOS:** `~/Library/Application Support/dev.ddre4m.clex/`
- **Linux:** `~/.config/clex/`
- **Windows:** `%APPDATA%\ddre4m\clex\config\`

You can customize the inline size threshold (up to `64 MiB`, default `5242880` bytes) in `settings.json`:

```json
{
  "blacklist": [
    { "BundleId": "com.1password.1password" },
    { "Name": "KeePassXC" }
  ],
  "threshold_bytes": 5242880
}
```

---

## Workspace Architecture

```text
clex/
├── clex/       # Binary & library crate (`clex-sync`): CLI, daemon, SPAKE2/X25519 crypto, mDNS/TCP, OS drivers
└── shared/     # Pure Crux core (`clex-core`): Model, Event, Effect state machine & unit tests
```

Run the test suite across both crates:

```sh
cargo test --workspace
```

To verify packaging before a crates.io release:

```sh
cargo publish --workspace --dry-run --locked
```

---

## License

MIT. See [LICENSE](LICENSE).
