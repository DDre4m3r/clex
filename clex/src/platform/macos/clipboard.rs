use std::{
    ffi::{CStr, CString, OsStr},
    fs::{self, File},
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardItem, NSPasteboardWriting,
    NSRunningApplication, NSWorkspace,
};
use objc2_foundation::{NSArray, NSBundle, NSData, NSDictionary, NSString, NSURL};
use sha2::{Digest, Sha256};
use shared::{
    BlacklistRule, ClipboardContent, ClipboardSource, FileMeta, InlineContent, LocalFile,
};

use super::ClipboardChange;

const CONCEALED: &str = "org.nspasteboard.ConcealedType";
const FILE_URL: &str = "public.file-url";
const TEXT: &str = "public.utf8-plain-text";
const PNG: &str = "public.png";
const TIFF: &str = "public.tiff";

pub(super) struct Clipboard {
    board: Retained<NSPasteboard>,
    revision: u64,
}

impl Clipboard {
    pub(super) fn new(board: Retained<NSPasteboard>) -> Self {
        let revision = board.changeCount() as u64;
        Self { board, revision }
    }

    pub(super) fn poll(&mut self, blacklist: &[BlacklistRule]) -> Option<ClipboardChange> {
        let revision = self.board.changeCount() as u64;
        if revision == self.revision {
            return None;
        }
        self.revision = revision;
        if self.concealed() {
            return None;
        }
        let source = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|app| source(&app));
        BlacklistRule::allows_capture(blacklist, source.as_ref())
            .then_some(ClipboardChange { revision, source })
    }

    fn concealed(&self) -> bool {
        let marker = NSString::from_str(CONCEALED);
        self.board
            .types()
            .is_some_and(|types| types.containsObject(&marker))
            || self.board.pasteboardItems().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.types().containsObject(&marker))
            })
    }

    pub(super) fn read(&self, change: &ClipboardChange) -> io::Result<Option<ClipboardContent>> {
        if self.board.changeCount() as u64 != change.revision || self.concealed() {
            return Ok(None);
        }
        let content = self.read_content()?;
        Ok(content.filter(|_| self.board.changeCount() as u64 == change.revision))
    }

    fn read_content(&self) -> io::Result<Option<ClipboardContent>> {
        if let Some(items) = self.board.pasteboardItems() {
            let file_type = NSString::from_str(FILE_URL);
            let files: Vec<_> = items
                .iter()
                .filter_map(|item| item.stringForType(&file_type))
                .map(|value| {
                    let url = NSURL::URLWithString(&value)
                        .ok_or_else(|| io::Error::other("invalid clipboard URL"))?;
                    local_file(path_from_url(&url)?)
                })
                .collect::<io::Result<_>>()?;
            if !files.is_empty() {
                return Ok(Some(ClipboardContent::Files(files)));
            }
        }
        let content = if let Some(png) = self.board.dataForType(&NSString::from_str(PNG)) {
            Some(InlineContent::Png(png.to_vec()))
        } else if let Some(tiff) = self.board.dataForType(&NSString::from_str(TIFF)) {
            Some(InlineContent::Png(tiff_to_png(&tiff)?))
        } else {
            self.board
                .stringForType(&NSString::from_str(TEXT))
                .map(|text| InlineContent::Text(text.to_string()))
        };
        Ok(content.map(ClipboardContent::Inline))
    }

    pub(super) fn write(&mut self, content: &ClipboardContent) -> io::Result<()> {
        let items = clipboard_items(content)?;
        if items.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty clipboard file list",
            ));
        }
        let objects = NSArray::from_retained_slice(&items);
        self.revision = self.board.clearContents() as u64;
        if !self.board.writeObjects(&objects) {
            return Err(io::Error::other("could not write macOS clipboard"));
        }
        // Keep the change count returned by our write transaction, even if another app writes next.
        Ok(())
    }
}

fn clipboard_items(
    content: &ClipboardContent,
) -> io::Result<Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>>> {
    let item = |value: &NSString, kind: &str| {
        let item = NSPasteboardItem::new();
        if item.setString_forType(value, &NSString::from_str(kind)) {
            Ok(ProtocolObject::from_retained(item))
        } else {
            Err(io::Error::other("invalid clipboard item"))
        }
    };
    match content {
        ClipboardContent::Inline(InlineContent::Text(text)) => {
            Ok(vec![item(&NSString::from_str(text), TEXT)?])
        }
        ClipboardContent::Inline(InlineContent::Png(png)) => {
            let image = NSPasteboardItem::new();
            if !image.setData_forType(&NSData::with_bytes(png), &NSString::from_str(PNG)) {
                return Err(io::Error::other("invalid clipboard PNG"));
            }
            Ok(vec![ProtocolObject::from_retained(image)])
        }
        ClipboardContent::Files(files) => files
            .iter()
            .map(|file| {
                let url = file_url(&file.path, false)?;
                let absolute = url
                    .absoluteString()
                    .ok_or_else(|| io::Error::other("invalid clipboard file URL"))?;
                item(&absolute, FILE_URL)
            })
            .collect(),
    }
}

fn tiff_to_png(tiff: &NSData) -> io::Result<Vec<u8>> {
    let bitmap = NSBitmapImageRep::imageRepWithData(tiff)
        .ok_or_else(|| io::Error::other("invalid clipboard image"))?;
    // Empty properties are valid for default PNG encoding.
    unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .map(|png| png.to_vec())
    .ok_or_else(|| io::Error::other("could not convert clipboard image to PNG"))
}

pub(super) fn file_url(path: &Path, directory: bool) -> io::Result<Retained<NSURL>> {
    let bytes = CString::new(path.as_os_str().as_bytes())?;
    // NSURL copies the null-terminated path while this CString is alive.
    Ok(unsafe {
        NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
            std::ptr::NonNull::from(&bytes.as_bytes_with_nul()[0]).cast(),
            directory,
            None,
        )
    })
}

pub(super) fn path_from_url(url: &NSURL) -> io::Result<PathBuf> {
    if !url.isFileURL() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local file URL",
        ));
    }
    // The returned C string is owned by the live NSURL and copied before it is released.
    let bytes = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) }.to_bytes();
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}

fn local_file(path: PathBuf) -> io::Result<LocalFile> {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| io::Error::other("invalid clipboard filename"))?
        .to_owned();
    let mut file = File::open(&path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard path is not a regular file",
        ));
    }
    let mut sha = Sha256::new();
    let size = io::copy(&mut file, &mut sha)?;
    Ok(LocalFile {
        path,
        meta: FileMeta {
            name,
            size,
            sha256: sha.finalize().into(),
        },
    })
}

fn source(app: &NSRunningApplication) -> Option<ClipboardSource> {
    let name = app
        .localizedName()
        .map(|name| name.to_string())
        .filter(|name| !name.is_empty())?;
    Some(ClipboardSource {
        name,
        bundle_id: app.bundleIdentifier().map(|id| id.to_string()),
    })
}

pub(super) fn candidates() -> Vec<ClipboardSource> {
    let mut apps: Vec<_> = NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter_map(|app| source(&app))
        .collect();
    collect_bundles(Path::new("/Applications"), &mut apps);
    collect_bundles(Path::new("/System/Applications"), &mut apps);
    if let Some(user) = directories::BaseDirs::new() {
        collect_bundles(&user.home_dir().join("Applications"), &mut apps);
    }
    apps.sort_by(|a, b| (&a.name, &a.bundle_id).cmp(&(&b.name, &b.bundle_id)));
    apps.dedup();
    apps
}

fn collect_bundles(directory: &Path, apps: &mut Vec<ClipboardSource>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(OsStr::to_str) == Some("app") {
            if let Some(app) = bundle_source(&path) {
                apps.push(app);
            }
        } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect_bundles(&path, apps);
        }
    }
}

fn bundle_source(path: &Path) -> Option<ClipboardSource> {
    let url = file_url(path, true).ok()?;
    let bundle = NSBundle::bundleWithURL(&url)?;
    let name = ["CFBundleDisplayName", "CFBundleName"]
        .into_iter()
        .find_map(|key| {
            bundle
                .objectForInfoDictionaryKey(&NSString::from_str(key))?
                .downcast::<NSString>()
                .ok()
                .map(|name| name.to_string())
        })
        .or_else(|| path.file_stem().and_then(OsStr::to_str).map(str::to_owned))?;
    Some(ClipboardSource {
        name,
        bundle_id: bundle.bundleIdentifier().map(|id| id.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::rc::autoreleasepool;

    #[test]
    fn compares_application_names_and_exact_bundle_ids() {
        let source = ClipboardSource {
            name: "KeePassXC".into(),
            bundle_id: Some("org.keepassxc.keepassxc".into()),
        };
        let name = BlacklistRule::Name("keepassxc".into());
        let bundle = BlacklistRule::BundleId("org.keepassxc.keepassxc".into());
        let prefix = BlacklistRule::BundleId("org.keepassxc".into());
        assert!(!BlacklistRule::allows_capture(
            std::slice::from_ref(&name),
            Some(&source)
        ));
        assert!(!BlacklistRule::allows_capture(&[bundle], Some(&source)));
        assert!(BlacklistRule::allows_capture(&[prefix], Some(&source)));
        assert!(!BlacklistRule::allows_capture(&[name], None));
        assert!(BlacklistRule::allows_capture(&[], None));
    }

    #[test]
    fn native_pasteboard_round_trip_skips_local_and_concealed_writes() {
        autoreleasepool(|_| {
            let board = NSPasteboard::pasteboardWithUniqueName();
            let mut reader = Clipboard::new(board.clone());
            let mut writer = Clipboard::new(board.clone());
            let content = ClipboardContent::Inline(InlineContent::Text("Clex test".into()));
            writer.write(&content).unwrap();
            assert!(writer.poll(&[]).is_none());
            let change = reader
                .poll(&[])
                .expect("other instance detected clipboard write");
            assert_eq!(reader.read(&change).unwrap(), Some(content));
            board.clearContents();
            assert!(
                board.setString_forType(&NSString::from_str("secret"), &NSString::from_str(TEXT))
            );
            assert!(board.setData_forType(Some(&NSData::new()), &NSString::from_str(CONCEALED)));
            assert!(reader.poll(&[]).is_none());
            let concealed = ClipboardChange {
                revision: board.changeCount() as u64,
                source: None,
            };
            assert!(reader.read(&concealed).unwrap().is_none());
            assert!(reader.read(&change).unwrap().is_none());
            board.clearContents();
        });
    }

    #[test]
    fn native_pasteboard_round_trips_multiple_files() {
        autoreleasepool(|_| {
            let temp = tempfile::tempdir().unwrap();
            let paths = [temp.path().join("one % #.txt"), temp.path().join("два.txt")];
            for path in &paths {
                fs::write(path, b"file data").unwrap();
            }
            let content = ClipboardContent::Files(
                paths
                    .into_iter()
                    .map(|path| local_file(path).unwrap())
                    .collect(),
            );
            let board = NSPasteboard::pasteboardWithUniqueName();
            let mut reader = Clipboard::new(board.clone());
            Clipboard::new(board.clone()).write(&content).unwrap();
            let change = reader.poll(&[]).unwrap();
            assert_eq!(reader.read(&change).unwrap(), Some(content));
            board.clearContents();
        });
    }
}
