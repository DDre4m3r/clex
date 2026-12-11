use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use shared::{FileMeta, FileOffer, InlineContent, TransferSource};

use super::{Channel, invalid};

pub(super) const CHUNK_BYTES: usize = 64 * 1024;

impl Channel {
    pub fn send_files(&mut self, offer: &FileOffer, source: &TransferSource) -> io::Result<()> {
        let mut buffer = vec![0; CHUNK_BYTES];
        match source {
            TransferSource::Inline(data) => {
                let [meta] = offer.files.as_slice() else {
                    return Err(invalid("invalid inline transfer offer"));
                };
                let bytes = match data {
                    InlineContent::Text(text) => text.as_bytes(),
                    InlineContent::Png(png) => png.as_slice(),
                };
                self.send_file(meta, bytes, &mut buffer)?;
            }
            TransferSource::Files(files) => {
                if files.len() != offer.files.len() || files.is_empty() {
                    return Err(invalid("transfer source does not match offer"));
                }
                for (file, meta) in files.iter().zip(&offer.files) {
                    self.send_file(meta, File::open(&file.path)?, &mut buffer)?;
                }
            }
        }
        self.send_frame(&[])
    }

    fn send_file(
        &mut self,
        meta: &FileMeta,
        mut source: impl Read,
        buffer: &mut [u8],
    ) -> io::Result<()> {
        let mut acc = Sha256::new();
        let mut remaining = meta.size;
        while remaining != 0 {
            let len = remaining.min(buffer.len() as u64) as usize;
            source.read_exact(&mut buffer[..len])?;
            acc.update(&buffer[..len]);
            self.send_frame(&buffer[..len])?;
            remaining -= len as u64;
        }
        if source.read(&mut buffer[..1])? != 0 || <[u8; 32]>::from(acc.finalize()) != meta.sha256 {
            return Err(invalid("source file changed since the offer"));
        }
        Ok(())
    }

    pub fn receive_files(
        &mut self,
        offer: &FileOffer,
        directory: &Path,
        mut progress: impl FnMut(u64, Duration),
    ) -> io::Result<()> {
        let paths = destinations(directory, offer)?;
        offer
            .files
            .iter()
            .try_fold(0_u64, |sum, meta| sum.checked_add(meta.size))
            .ok_or_else(|| invalid("transfer file sizes overflow"))?;
        let mut received = 0;
        let start = Instant::now();
        let mut staged = Vec::new();
        for (meta, final_path) in offer.files.iter().zip(paths) {
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            self.receive_file(meta, &mut file, |bytes| {
                received += bytes;
                progress(received, start.elapsed());
            })?;
            file.as_file().sync_all()?;
            staged.push((file, final_path));
        }
        self.receive_frame(0)?;
        for (file, path) in staged {
            file.persist_noclobber(path).map_err(|err| err.error)?;
        }
        Ok(())
    }

    fn receive_file(
        &mut self,
        meta: &FileMeta,
        destination: &mut impl Write,
        mut progress: impl FnMut(u64),
    ) -> io::Result<()> {
        let mut acc = Sha256::new();
        let mut remaining = meta.size;
        while remaining != 0 {
            let len = remaining.min(CHUNK_BYTES as u64) as usize;
            let block = self.receive_frame(len)?;
            if block.len() != len {
                return Err(invalid("unexpected file chunk length"));
            }
            acc.update(&block);
            destination.write_all(&block)?;
            progress(len as u64);
            remaining -= len as u64;
        }
        if <[u8; 32]>::from(acc.finalize()) != meta.sha256 {
            return Err(invalid("file SHA-256 does not match offer"));
        }
        Ok(())
    }
}

pub(super) fn destinations(directory: &Path, offer: &FileOffer) -> io::Result<Vec<PathBuf>> {
    if offer.files.is_empty() {
        return Err(invalid("empty file offer"));
    }
    let mut names = HashSet::new();
    offer.files.iter().map(|meta| {
        let name = Path::new(&meta.name);
        if !matches!(name.components().next(), Some(Component::Normal(part)) if part == name.as_os_str())
            || meta.name.contains('\0')
            || cfg!(windows) && meta.name.contains(':')
        {
            return Err(invalid("offer contains an invalid filename"));
        }
        if !names.insert(&meta.name) {
            return Err(invalid("offer contains duplicate filenames"));
        }
        let path = directory.join(name);
        match fs::symlink_metadata(&path) {
            Ok(_) => Err(io::Error::new(ErrorKind::AlreadyExists, "download destination already exists")),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(path),
            Err(error) => Err(error),
        }
    }).collect()
}
