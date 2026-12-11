use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const DEFAULT_THRESHOLD_BYTES: usize = 5 * 1024 * 1024;
pub type PeerId = [u8; 32];
pub type TransferId = [u8; 16];
pub type ContentHash = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServiceState {
    #[default]
    Active,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeerMode {
    #[default]
    Bidirectional,
    SendOnly,
    ReceiveOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlacklistRule {
    Name(String),
    BundleId(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardSource {
    pub name: String,
    pub bundle_id: Option<String>,
}

impl BlacklistRule {
    pub fn allows_capture(rules: &[Self], source: Option<&ClipboardSource>) -> bool {
        rules.is_empty()
            || source.is_some_and(|source| !rules.iter().any(|rule| rule.matches(source)))
    }

    pub fn matches(&self, source: &ClipboardSource) -> bool {
        match self {
            Self::Name(name) => name.to_lowercase() == source.name.to_lowercase(),
            Self::BundleId(id) => source.bundle_id.as_ref() == Some(id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InlineContent {
    Text(String),
    Png(Vec<u8>),
}

impl InlineContent {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Png(png) => png,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.bytes().len()
    }

    pub fn hash(&self) -> ContentHash {
        let tag = match self {
            Self::Text(_) => 0,
            Self::Png(_) => 1,
        };
        Sha256::new()
            .chain_update([tag])
            .chain_update(self.bytes())
            .finalize()
            .into()
    }

    pub(crate) fn file_meta(&self) -> FileMeta {
        let name = match self {
            Self::Text(_) => "clipboard.txt",
            Self::Png(_) => "clipboard.png",
        };
        FileMeta {
            name: name.into(),
            size: self.len() as u64,
            sha256: Sha256::digest(self.bytes()).into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMeta {
    pub name: String,
    pub size: u64,
    pub sha256: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFile {
    pub path: PathBuf,
    pub meta: FileMeta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    Inline(InlineContent),
    Files(Vec<LocalFile>),
}

impl ClipboardContent {
    pub(crate) fn hash(&self) -> ContentHash {
        match self {
            Self::Inline(content) => content.hash(),
            Self::Files(files) => {
                let mut digest = Sha256::new_with_prefix([2]);
                for file in files {
                    let meta = &file.meta;
                    digest.update((meta.name.len() as u64).to_be_bytes());
                    digest.update(meta.name.as_bytes());
                    digest.update(meta.size.to_be_bytes());
                    digest.update(meta.sha256);
                }
                digest.finalize().into()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferSource {
    Inline(InlineContent),
    Files(Vec<LocalFile>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TransferKey {
    pub peer: PeerId,
    pub id: TransferId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOffer {
    pub id: TransferId,
    pub files: Vec<FileMeta>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferState {
    PendingApproval,
    ChoosingDestination,
    Downloading {
        received: u64,
        last_reported: Duration,
    },
}

#[derive(Debug)]
pub struct TransferSession {
    pub offer: FileOffer,
    pub total_bytes: u64,
    pub state: TransferState,
}

pub struct Model {
    pub(crate) state: ServiceState,
    pub(crate) peers: BTreeMap<PeerId, PeerMode>,
    pub(crate) blacklist: Vec<BlacklistRule>,
    pub(crate) threshold_bytes: usize,
    pub(crate) last_clipboard_hash: Option<ContentHash>,
    pub(crate) downloads: BTreeMap<TransferKey, TransferSession>,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            state: ServiceState::default(),
            peers: BTreeMap::new(),
            blacklist: Vec::new(),
            threshold_bytes: DEFAULT_THRESHOLD_BYTES,
            last_clipboard_hash: None,
            downloads: BTreeMap::new(),
        }
    }
}
