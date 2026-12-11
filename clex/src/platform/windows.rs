use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
};

use clipboard_rs::{
    Clipboard, ClipboardContent as WindowsContent, ClipboardContext, ClipboardHandler,
    ClipboardWatcher, ClipboardWatcherContext, ContentFormat, RustImageData, WatcherShutdown,
    common::RustImage,
};
use shared::{
    BlacklistRule, ClipboardContent, ClipboardSource, FileOffer, InlineContent, OfferAction,
    TransferKey,
};
use win32_notif::{
    NotificationActivatedEventHandler, NotificationBuilder, NotificationDataSet, ToastsNotifier,
    notification::{
        AdaptiveText,
        actions::ActionButton,
        visual::{
            Text,
            progress::{Progress, ProgressValue},
        },
    },
    registration::RegistrationBuilder,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            DataExchange::{GetClipboardOwner, GetClipboardSequenceNumber},
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
    core::PWSTR,
};

use super::{ClipboardChange, PlatformDriver, local_file};

const APP_ID: &str = "dev.ddre4m.clex";
const GROUP: &str = "Clex";
const LOCAL_WRITE: &str = "dev.ddre4m.clex.localClipboard";
const CONCEALED: &str = "ExcludeClipboardContentFromMonitorProcessing";
const ACTIONS: [(&str, &str, OfferAction); 3] = [
    ("reject", "Отменить", OfferAction::Reject),
    ("choose-folder", "Загрузить в...", OfferAction::ChooseFolder),
    ("downloads", "Загрузить", OfferAction::UseDownloads),
];

struct Watch(Sender<u32>);

impl ClipboardHandler for Watch {
    fn on_clipboard_change(&mut self) {
        let _ = self.0.send(clipboard_revision());
    }
}

pub struct WindowsDriver {
    clipboard: ClipboardContext,
    watch: Option<WatcherShutdown>,
    revisions: Receiver<u32>,
    revision: u32,
    notifier: ToastsNotifier,
    actions: Receiver<(TransferKey, OfferAction)>,
    action_sender: Sender<(TransferKey, OfferAction)>,
    active_toasts: BTreeMap<TransferKey, String>,
}

impl WindowsDriver {
    pub fn new() -> io::Result<Self> {
        RegistrationBuilder::new(APP_ID)
            .map_err(other)?
            .with_display_name("Clex")
            .register()
            .map_err(other)?;
        let notifier = ToastsNotifier::new(Some(APP_ID)).map_err(other)?;
        let clipboard = ClipboardContext::new().map_err(other)?;
        let (sender, revisions) = mpsc::channel();
        let mut watcher = ClipboardWatcherContext::new().map_err(other)?;
        watcher.add_handler(Watch(sender));
        let watch = watcher.get_shutdown_channel();
        let revision = clipboard_revision();
        std::thread::Builder::new()
            .name("clex-win-clipboard".into())
            .spawn(move || watcher.start_watch())?;
        let (action_sender, actions) = mpsc::channel();
        Ok(Self {
            clipboard,
            watch: Some(watch),
            revisions,
            revision,
            notifier,
            actions,
            action_sender,
            active_toasts: BTreeMap::new(),
        })
    }

    fn toast_tag(&mut self, transfer: TransferKey) -> String {
        self.active_toasts
            .entry(transfer)
            .or_insert_with(|| {
                let hash = blake3::Hasher::new()
                    .update(&transfer.peer)
                    .update(&transfer.id)
                    .finalize();
                hash.to_hex()[..16].to_owned()
            })
            .clone()
    }

    fn progress_toast(&self, tag: &str, percent: u8, status: &str) -> io::Result<()> {
        NotificationBuilder::new()
            .visual(Text::create(0, "Clex"))
            .visual(Progress::create(
                AdaptiveText::BindTo("progressStatus"),
                ProgressValue::BindTo("progressValue"),
            ))
            .value("progressStatus", status)
            .value("progressValue", (f64::from(percent) / 100.0).to_string())
            .build(0, &self.notifier, tag, GROUP)
            .map_err(other)?
            .show()
            .map_err(other)
    }

    fn update_progress(&self, tag: &str, percent: u8, status: &str) -> io::Result<()> {
        let data = NotificationDataSet::new().map_err(other)?;
        data.insert("progressStatus", status).map_err(other)?;
        data.insert("progressValue", &(f64::from(percent) / 100.0).to_string())
            .map_err(other)?;
        let result = self.notifier.update(&data, GROUP, tag).map_err(other)?;
        if result.0 == 0 {
            Ok(())
        } else {
            // A dismissed or expired notification cannot be updated.
            self.progress_toast(tag, percent, status)
        }
    }
}

impl Drop for WindowsDriver {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            watch.stop();
        }
    }
}

impl PlatformDriver for WindowsDriver {
    fn poll_clipboard(
        &mut self,
        blacklist: &[BlacklistRule],
    ) -> io::Result<Option<ClipboardChange>> {
        // The sequence number also covers the interval while the listener's window is starting.
        self.revisions.try_iter().for_each(drop);
        let revision = clipboard_revision();
        if self.revision == revision {
            return Ok(None);
        }
        self.revision = revision;
        let source = clipboard_source();
        if !BlacklistRule::allows_capture(blacklist, source.as_ref()) || protected(&self.clipboard)
        {
            return Ok(None);
        }
        Ok(Some(ClipboardChange {
            revision: u64::from(revision),
            source,
        }))
    }

    fn read_clipboard(&mut self, change: &ClipboardChange) -> io::Result<Option<ClipboardContent>> {
        if u64::from(clipboard_revision()) != change.revision || protected(&self.clipboard) {
            return Ok(None);
        }
        let content = if self.clipboard.has(ContentFormat::Files) {
            let files = self
                .clipboard
                .get_files()
                .map_err(other)?
                .into_iter()
                .map(|path| local_file(PathBuf::from(path)))
                .collect::<io::Result<_>>()?;
            ClipboardContent::Files(files)
        } else if self.clipboard.has(ContentFormat::Image) {
            let image = self
                .clipboard
                .get_image()
                .map_err(other)?
                .to_png()
                .map_err(other)?;
            ClipboardContent::Inline(InlineContent::Png(image.get_bytes().to_vec()))
        } else if self.clipboard.has(ContentFormat::Text) {
            ClipboardContent::Inline(InlineContent::Text(
                self.clipboard.get_text().map_err(other)?,
            ))
        } else {
            return Ok(None);
        };
        Ok((u64::from(clipboard_revision()) == change.revision).then_some(content))
    }

    fn write_clipboard(&mut self, content: &ClipboardContent) -> io::Result<()> {
        let data = match content {
            ClipboardContent::Inline(InlineContent::Text(text)) => {
                WindowsContent::Text(text.clone())
            }
            ClipboardContent::Inline(InlineContent::Png(png)) => {
                WindowsContent::Image(RustImageData::from_bytes(png).map_err(other)?)
            }
            ClipboardContent::Files(files) => WindowsContent::Files(
                files
                    .iter()
                    .map(|file| {
                        file.path
                            .to_str()
                            .map(str::to_owned)
                            .ok_or_else(|| io::Error::other("invalid clipboard path"))
                    })
                    .collect::<io::Result<_>>()?,
            ),
        };
        self.clipboard
            .set(vec![
                data,
                WindowsContent::Other(LOCAL_WRITE.into(), vec![1]),
            ])
            .map_err(other)
    }

    fn blacklist_candidates(&mut self) -> io::Result<Vec<ClipboardSource>> {
        candidates()
    }

    fn show_offer_notification(
        &mut self,
        transfer: TransferKey,
        offer: &FileOffer,
    ) -> io::Result<()> {
        let tag = self.toast_tag(transfer);
        let title = format!("Clex · Файлы ({})", offer.files.len());
        let names = offer
            .files
            .iter()
            .take(3)
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut builder = NotificationBuilder::new()
            .visual(Text::create(0, &title))
            .visual(Text::create(1, &names));
        for (id, label, _) in ACTIONS {
            builder = builder.action(ActionButton::create(label).with_id(id));
        }
        let actions = self.action_sender.clone();
        builder
            .on_activated(NotificationActivatedEventHandler::new(move |_, args| {
                if let Some(id) = args.and_then(|args| args.button_id)
                    && let Some((_, _, action)) = ACTIONS.iter().find(|(key, _, _)| *key == id)
                {
                    let _ = actions.send((transfer, *action));
                }
                Ok(())
            }))
            .build(0, &self.notifier, &tag, GROUP)
            .map_err(other)?
            .show()
            .map_err(other)
    }

    fn poll_offer_action(&mut self) -> io::Result<Option<(TransferKey, OfferAction)>> {
        let action = self.actions.try_recv().ok();
        if let Some((transfer, OfferAction::Reject)) = action {
            self.active_toasts.remove(&transfer);
        }
        Ok(action)
    }

    fn start_download_notification(
        &mut self,
        transfer: TransferKey,
        _directory: &Path,
    ) -> io::Result<()> {
        let tag = self.toast_tag(transfer);
        self.progress_toast(&tag, 0, "Загрузка")
    }

    fn update_progress_notification(
        &mut self,
        transfer: TransferKey,
        percent: u8,
    ) -> io::Result<()> {
        let tag = self.toast_tag(transfer);
        self.update_progress(&tag, percent.min(100), "Загрузка")
    }

    fn finish_notification(&mut self, transfer: TransferKey, succeeded: bool) -> io::Result<()> {
        let tag = self.toast_tag(transfer);
        self.active_toasts.remove(&transfer);
        if succeeded {
            self.update_progress(&tag, 100, "Загрузка завершена")
        } else {
            NotificationBuilder::new()
                .visual(Text::create(0, "Clex · Ошибка загрузки"))
                .build(0, &self.notifier, &tag, GROUP)
                .map_err(other)?
                .show()
                .map_err(other)
        }
    }

    fn select_download_directory(&mut self, use_downloads: bool) -> io::Result<Option<PathBuf>> {
        if use_downloads {
            return directories::UserDirs::new()
                .and_then(|dirs| dirs.download_dir().map(PathBuf::from))
                .map(Some)
                .ok_or_else(|| io::Error::other("system Downloads directory is unavailable"));
        }
        Ok(rfd::FileDialog::new()
            .set_title("Папка загрузки Clex")
            .pick_folder())
    }
}

fn protected(clipboard: &ClipboardContext) -> bool {
    [LOCAL_WRITE, CONCEALED]
        .into_iter()
        .any(|format| clipboard.has(ContentFormat::Other(format.into())))
}

fn clipboard_revision() -> u32 {
    // No arguments or caller-owned buffers.
    unsafe { GetClipboardSequenceNumber() }
}

fn clipboard_source() -> Option<ClipboardSource> {
    // Both calls return an HWND owned by Windows, and the PID is copied to the local variable.
    let pid = unsafe {
        let window = GetClipboardOwner().unwrap_or_else(|_| GetForegroundWindow());
        if window.is_invalid() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        pid
    };
    if pid == 0 {
        return None;
    }
    let process =
        OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? });
    let mut path = vec![0_u16; 32_768];
    let mut len = path.len() as u32;
    // The buffer has len initialized UTF-16 slots and remains allocated during the call.
    unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    let path = OsString::from_wide(&path[..len as usize]);
    Path::new(&path)
        .file_name()?
        .to_str()
        .map(|name| ClipboardSource {
            name: name.into(),
            bundle_id: None,
        })
}

pub fn candidates() -> io::Result<Vec<ClipboardSource>> {
    // The snapshot is released by OwnedHandle. Process32* fills the initialized sized structure.
    let snapshot =
        OwnedHandle(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.map_err(other)?);
    let mut process = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    unsafe { Process32FirstW(snapshot.0, &mut process) }.map_err(other)?;
    let mut names = Vec::new();
    loop {
        let len = process
            .szExeFile
            .iter()
            .position(|&part| part == 0)
            .unwrap_or(process.szExeFile.len());
        if let Ok(name) = String::from_utf16(&process.szExeFile[..len]) {
            names.push(name);
        }
        if unsafe { Process32NextW(snapshot.0, &mut process) }.is_err() {
            break;
        }
    }
    let app_paths = r"Software\Microsoft\Windows\CurrentVersion\App Paths";
    for (root, path) in [
        (windows_registry::CURRENT_USER, app_paths),
        (windows_registry::LOCAL_MACHINE, app_paths),
        (windows_registry::CLASSES_ROOT, "Applications"),
    ] {
        if let Ok(key) = root.open(path)
            && let Ok(entries) = key.keys()
        {
            names.extend(entries.filter(|name| name.to_ascii_lowercase().ends_with(".exe")));
        }
    }
    names.sort_unstable();
    names.dedup();
    Ok(names
        .into_iter()
        .map(|name| ClipboardSource {
            name,
            bundle_id: None,
        })
        .collect())
}

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // This wrapper owns one handle returned by a successful Win32 call.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn other(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}
