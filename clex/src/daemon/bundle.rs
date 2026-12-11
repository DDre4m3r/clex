use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    process::Command,
};

const PLIST: &[u8] = include_bytes!("../../macos/Info.plist");
const ICON: &[u8] = include_bytes!("../../macos/icon.icns");

pub(super) fn prepare(directory: &Path, source: &Path) -> io::Result<PathBuf> {
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("bundle.lock"))?;
    lock.lock()?;
    let app = directory.join("Clex.app");
    let executable = app.join("Contents/MacOS/clex");
    let metadata = fs::metadata(source)?;
    let fingerprint = format!("{}\n{:?}", metadata.len(), metadata.modified()?);
    let stamp = directory.join("bundle-source");
    let copy_executable = fs::canonicalize(source)? != executable
        && (fs::read_to_string(&stamp).ok().as_deref() != Some(&fingerprint)
            || !executable.is_file());
    let updated = materialize(&app, source, copy_executable)?;
    if updated
        || !Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict"])
            .arg(&app)
            .output()?
            .status
            .success()
    {
        let output = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&app)
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "Could not sign {}: {}",
                app.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        fs::write(stamp, fingerprint)?;
    }
    Ok(executable)
}

fn materialize(app: &Path, source: &Path, copy_executable: bool) -> io::Result<bool> {
    let contents = app.join("Contents");
    let bin = contents.join("MacOS");
    let resources = contents.join("Resources");
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(&resources)?;
    let plist_updated = write_resource(&contents.join("Info.plist"), PLIST)?;
    let icon_updated = write_resource(&resources.join("icon.icns"), ICON)?;

    if copy_executable {
        let copy = tempfile::NamedTempFile::new_in(&bin)?;
        fs::copy(source, copy.path())?;
        copy.persist(bin.join("clex"))
            .map_err(|error| error.error)?;
    }
    Ok(plist_updated || icon_updated || copy_executable)
}

fn write_resource(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    match fs::read(path) {
        Ok(existing) if existing == bytes => return Ok(false),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::write(path, bytes)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materializes_and_updates_the_app_bundle() {
        let directory = tempfile::tempdir().unwrap();
        let app = directory.path().join("Clex.app");
        let source = directory.path().join("clex");
        fs::write(&source, b"binary").unwrap();

        let executable = app.join("Contents/MacOS/clex");
        assert!(materialize(&app, &source, true).unwrap());
        assert_eq!(fs::read(&executable).unwrap(), b"binary");
        assert_eq!(
            fs::read(app.join("Contents/Resources/icon.icns")).unwrap(),
            ICON
        );
        let plist = fs::read_to_string(app.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("<key>LSUIElement</key>\n  <true/>"));
        assert!(plist.contains("<key>CFBundleIconFile</key>\n  <string>icon.icns</string>"));
        assert!(!materialize(&app, &source, false).unwrap());

        fs::write(&source, b"updated binary").unwrap();
        assert!(materialize(&app, &source, true).unwrap());
        assert_eq!(fs::read(executable).unwrap(), b"updated binary");
    }
}
