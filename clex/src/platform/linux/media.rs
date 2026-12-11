use std::{
    io::{self, Read, Write},
    os::fd::AsFd,
    path::PathBuf,
    time::{Duration, Instant},
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
};
use shared::{ClipboardContent, InlineContent};
use url::Url;

use super::{local_file, other};

pub(super) const FILES: &str = "text/uri-list";
pub(super) const PNG: &str = "image/png";
pub(super) const TEXT: &str = "text/plain;charset=utf-8";
pub(super) const LOCAL_WRITE: &str = "application/x-clex-clipboard";
const CONCEALED: [&str; 2] = [
    "org.nspasteboard.ConcealedType",
    "x-kde-passwordManagerHint",
];
const IDLE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn selected_format(formats: &[String]) -> Option<&'static str> {
    if formats
        .iter()
        .any(|name| name == LOCAL_WRITE || CONCEALED.contains(&name.as_str()))
    {
        return None;
    }
    [FILES, PNG, TEXT, "UTF8_STRING", "text/plain"]
        .into_iter()
        .find(|candidate| formats.iter().any(|name| name == candidate))
}

pub(super) fn decode(mime: &str, data: Vec<u8>) -> io::Result<ClipboardContent> {
    match mime {
        FILES => {
            let text = std::str::from_utf8(&data).map_err(other)?;
            let files = text
                .lines()
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .map(|line| local_file(file_path(line)?))
                .collect::<io::Result<Vec<_>>>()?;
            if files.is_empty() {
                return Err(io::Error::other("clipboard file list is empty"));
            }
            Ok(ClipboardContent::Files(files))
        }
        PNG => Ok(ClipboardContent::Inline(InlineContent::Png(data))),
        _ => Ok(ClipboardContent::Inline(InlineContent::Text(
            String::from_utf8(data).map_err(other)?,
        ))),
    }
}

pub(super) fn encode(content: &ClipboardContent) -> io::Result<(&'static str, Vec<u8>)> {
    match content {
        ClipboardContent::Inline(InlineContent::Text(text)) => Ok((TEXT, text.as_bytes().to_vec())),
        ClipboardContent::Inline(InlineContent::Png(png)) => Ok((PNG, png.clone())),
        ClipboardContent::Files(files) => {
            if files.is_empty() {
                return Err(io::Error::other("clipboard file list is empty"));
            }
            let mut list = String::new();
            for file in files {
                let uri = Url::from_file_path(&file.path)
                    .map_err(|()| io::Error::other("invalid local file path"))?;
                list.push_str(uri.as_str());
                list.push_str("\r\n");
            }
            Ok((FILES, list.into_bytes()))
        }
    }
}

pub(super) fn file_path(uri: &str) -> io::Result<PathBuf> {
    Url::parse(uri)
        .map_err(other)?
        .to_file_path()
        .map_err(|()| io::Error::other("expected a local file URL"))
}

pub(super) fn read_pipe(mut fd: impl Read + AsFd) -> io::Result<Vec<u8>> {
    nonblocking(&fd)?;
    let mut buffer = [0; 64 * 1024];
    let mut data = Vec::new();
    loop {
        wait_ready(&fd, PollFlags::IN)?;
        match fd.read(&mut buffer) {
            Ok(0) => return Ok(data),
            Ok(count) => data.extend_from_slice(&buffer[..count]),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn write_pipe(mut fd: impl Write + AsFd, mut data: &[u8]) -> io::Result<()> {
    nonblocking(&fd)?;
    while !data.is_empty() {
        wait_ready(&fd, PollFlags::OUT)?;
        match fd.write(data) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "clipboard transfer stopped",
                ));
            }
            Ok(count) => data = &data[count..],
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn nonblocking(fd: impl AsFd) -> io::Result<()> {
    Ok(fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?)
}

fn wait_ready(fd: &impl AsFd, flags: PollFlags) -> io::Result<()> {
    let deadline = Instant::now() + IDLE_TIMEOUT;
    let mut descriptors = [PollFd::new(fd, flags)];
    loop {
        let delay = deadline.saturating_duration_since(Instant::now());
        let timeout = Timespec {
            tv_sec: delay.as_secs() as _,
            tv_nsec: delay.subsec_nanos().into(),
        };
        match poll(&mut descriptors, Some(&timeout)) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "clipboard transfer timed out",
                ));
            }
            Ok(_) => return Ok(()),
            Err(error) if error == rustix::io::Errno::INTR && !delay.is_zero() => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_and_local_writes_take_precedence_over_readable_formats() {
        let files = FILES.to_owned();
        assert_eq!(
            selected_format(&[TEXT.into(), PNG.into(), files.clone()]),
            Some(FILES)
        );
        assert_eq!(selected_format(&[files.clone(), LOCAL_WRITE.into()]), None);
        assert_eq!(selected_format(&[files, CONCEALED[1].into()]), None);
    }

    #[test]
    fn file_urls_round_trip_escaped_and_unicode_names() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("файл #.txt");
        std::fs::write(&path, "contents").unwrap();
        let original = ClipboardContent::Files(vec![local_file(path).unwrap()]);
        let (mime, bytes) = encode(&original).unwrap();
        assert_eq!(mime, FILES);
        assert!(bytes.windows(3).any(|bytes| bytes == b"%23"));
        assert_eq!(decode(mime, bytes).unwrap(), original);
        assert!(file_path("file://remote.invalid/path").is_err());
    }
}
