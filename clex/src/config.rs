use std::{
    fs, io,
    path::{Path, PathBuf},
};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use shared::{BlacklistRule, DEFAULT_THRESHOLD_BYTES};

pub const MAX_INLINE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub blacklist: Vec<BlacklistRule>,
    pub threshold_bytes: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            blacklist: Vec::new(),
            threshold_bytes: DEFAULT_THRESHOLD_BYTES,
        }
    }
}

pub fn directory() -> io::Result<PathBuf> {
    ProjectDirs::from("dev", "ddre4m", "clex")
        .map(|project| project.config_dir().to_owned())
        .ok_or_else(|| io::Error::other("user configuration directory unavailable"))
}

pub fn load(directory: &Path) -> io::Result<Settings> {
    let settings = match fs::File::open(directory.join("settings.json")) {
        Ok(file) => serde_json::from_reader(file)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Settings::default(),
        Err(error) => return Err(error),
    };
    if settings.threshold_bytes > MAX_INLINE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "threshold_bytes exceeds the 64 MiB limit",
        ));
    }
    Ok(settings)
}
