use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use shared::{
    BlacklistRule, ClipboardContent, ClipboardSource, FileOffer, OfferAction, TransferKey,
};

use super::{ClipboardChange, PlatformDriver, local_file};
use desktop::{Desktop, Notification, Signal};
use portal::Portal;
use wayland::Wayland;
use x11::X11;

mod applications;
mod desktop;
mod media;
mod portal;
mod wayland;
mod x11;

enum Backend {
    X11(Box<X11>),
    Wayland(Wayland),
    Portal(Portal),
}

pub struct LinuxDriver {
    backend: Backend,
    desktop: Desktop,
    revision: u64,
    notifications: BTreeMap<TransferKey, (u32, bool)>,
}

impl LinuxDriver {
    pub fn new(config: &Path) -> io::Result<Self> {
        let backend = if std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var_os("WAYLAND_SOCKET").is_some()
        {
            match Wayland::new() {
                Ok(watcher) => Backend::Wayland(watcher),
                Err(wl_clipboard_rs::paste::Error::MissingProtocol { .. }) => {
                    Backend::Portal(Portal::new(config.join("clipboard-portal-token"))?)
                }
                Err(error) => return Err(other(error)),
            }
        } else {
            Backend::X11(Box::new(X11::new()?))
        };
        Ok(Self {
            backend,
            desktop: Desktop::new()?,
            revision: 0,
            notifications: BTreeMap::new(),
        })
    }

    fn notification(
        &mut self,
        transfer: TransferKey,
        title: String,
        body: String,
        offer: bool,
        progress: Option<u8>,
    ) -> io::Result<()> {
        let replaces = self.notifications.get(&transfer).map_or(0, |&(id, _)| id);
        let id = self.desktop.notify(Notification {
            replaces,
            title,
            body,
            offer,
            progress,
        })?;
        self.notifications.insert(transfer, (id, offer));
        Ok(())
    }
}

impl PlatformDriver for LinuxDriver {
    fn poll_clipboard(
        &mut self,
        blacklist: &[BlacklistRule],
    ) -> io::Result<Option<ClipboardChange>> {
        let changed = match &mut self.backend {
            Backend::X11(clipboard) => clipboard.poll()?,
            Backend::Wayland(clipboard) => clipboard.poll()?,
            Backend::Portal(clipboard) => clipboard.poll()?,
        };
        if !changed {
            return Ok(None);
        }
        self.revision += 1;
        let source = match &self.backend {
            Backend::X11(clipboard) => clipboard.source(),
            Backend::Wayland(_) | Backend::Portal(_) => sway_source(),
        };
        Ok(
            BlacklistRule::allows_capture(blacklist, source.as_ref()).then_some(ClipboardChange {
                revision: self.revision,
                source,
            }),
        )
    }

    fn read_clipboard(&mut self, change: &ClipboardChange) -> io::Result<Option<ClipboardContent>> {
        if self.revision != change.revision {
            return Ok(None);
        }
        match &mut self.backend {
            Backend::X11(clipboard) => clipboard.read(),
            Backend::Wayland(clipboard) => clipboard.read(),
            Backend::Portal(clipboard) => clipboard.read(),
        }
    }

    fn write_clipboard(&mut self, content: &ClipboardContent) -> io::Result<()> {
        match &self.backend {
            Backend::X11(clipboard) => clipboard.write(content),
            Backend::Wayland(clipboard) => clipboard.write(content),
            Backend::Portal(clipboard) => clipboard.write(content),
        }
    }

    fn blacklist_candidates(&mut self) -> io::Result<Vec<ClipboardSource>> {
        candidates()
    }

    fn show_offer_notification(
        &mut self,
        transfer: TransferKey,
        offer: &FileOffer,
    ) -> io::Result<()> {
        let names = offer
            .files
            .iter()
            .take(3)
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        self.notification(
            transfer,
            format!("Clex · Файлы ({})", offer.files.len()),
            names,
            true,
            None,
        )
    }

    fn poll_offer_action(&mut self) -> io::Result<Option<(TransferKey, OfferAction)>> {
        for signal in self.desktop.signals.try_iter() {
            let (id, action) = match signal {
                Signal::Action(id, value) => (
                    id,
                    desktop::ACTIONS
                        .iter()
                        .find(|(key, _, _)| *key == value)
                        .map(|(_, _, action)| *action),
                ),
                Signal::Closed(id, reason) => (id, (reason == 2).then_some(OfferAction::Reject)),
            };
            let Some(action) = action else { continue };
            if let Some((&transfer, (_, offer))) = self
                .notifications
                .iter_mut()
                .find(|(_, (current, offer))| *current == id && *offer)
            {
                *offer = false;
                if action == OfferAction::Reject {
                    self.notifications.remove(&transfer);
                }
                return Ok(Some((transfer, action)));
            }
        }
        Ok(None)
    }

    fn start_download_notification(
        &mut self,
        transfer: TransferKey,
        _directory: &Path,
    ) -> io::Result<()> {
        self.update_progress_notification(transfer, 0)
    }

    fn update_progress_notification(
        &mut self,
        transfer: TransferKey,
        percent: u8,
    ) -> io::Result<()> {
        let percent = percent.min(100);
        self.notification(
            transfer,
            "Clex · Загрузка".into(),
            format!("{percent}%"),
            false,
            Some(percent),
        )
    }

    fn finish_notification(&mut self, transfer: TransferKey, succeeded: bool) -> io::Result<()> {
        let title = if succeeded {
            "Clex · Загрузка завершена"
        } else {
            "Clex · Ошибка загрузки"
        };
        let result = self.notification(transfer, title.into(), String::new(), false, None);
        self.notifications.remove(&transfer);
        result
    }

    fn select_download_directory(&mut self, use_downloads: bool) -> io::Result<Option<PathBuf>> {
        if use_downloads {
            return directories::UserDirs::new()
                .and_then(|dirs| dirs.download_dir().map(PathBuf::from))
                .map(Some)
                .ok_or_else(|| io::Error::other("system Downloads directory is unavailable"));
        }
        self.desktop.folder()
    }
}

fn process_source(pid: u32) -> Option<ClipboardSource> {
    let name = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let name = name.trim_end_matches('\n');
    (!name.is_empty()).then(|| ClipboardSource {
        name: name.into(),
        bundle_id: None,
    })
}

fn sway_source() -> Option<ClipboardSource> {
    std::env::var_os("SWAYSOCK")?;
    let report = std::process::Command::new("swaymsg")
        .args(["-r", "-t", "get_tree"])
        .output()
        .ok()?;
    if !report.status.success() {
        return None;
    }
    let tree: serde_json::Value = serde_json::from_slice(&report.stdout).ok()?;
    process_source(focused_pid(&tree)?)
}

fn focused_pid(node: &serde_json::Value) -> Option<u32> {
    if node["focused"].as_bool() == Some(true) {
        return node["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok());
    }
    ["nodes", "floating_nodes"]
        .into_iter()
        .filter_map(|key| node[key].as_array())
        .flatten()
        .find_map(focused_pid)
}

pub fn candidates() -> io::Result<Vec<ClipboardSource>> {
    let mut names: Vec<_> = fs::read_dir("/proc")?
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            process_source(pid)
        })
        .collect();
    names.extend(applications::installed());
    names.sort_by(|a, b| a.name.cmp(&b.name));
    names.dedup();
    Ok(names)
}

fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}
