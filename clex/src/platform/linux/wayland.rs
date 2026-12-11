use std::{
    io,
    sync::mpsc::{self, Receiver, Sender},
};

use shared::ClipboardContent;
use wl_clipboard_rs::{
    copy::{MimeSource, MimeType, Options, Source},
    paste::Seat,
    watch::{CancelHandle, ClipboardEvent, ClipboardType, Watcher},
};

use super::{media, other};

type ClipboardReply = Sender<io::Result<ClipboardContent>>;

pub(super) struct Wayland {
    events: Receiver<Sender<ClipboardReply>>,
    pending: Option<Sender<ClipboardReply>>,
    cancel: CancelHandle,
}

impl Wayland {
    pub(super) fn new() -> Result<Self, wl_clipboard_rs::paste::Error> {
        let mut watcher = Watcher::new(ClipboardType::Regular, Seat::Unspecified)?;
        let cancel = watcher.cancel_handle();
        let (send, events) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            // The first event describes the clipboard before Clex started.
            if watcher.next_event().is_err() {
                return;
            }
            while let Ok(Some(event)) = watcher.next_event() {
                let ClipboardEvent::Changed {
                    mime_types,
                    mut offer,
                    ..
                } = event
                else {
                    continue;
                };
                let Some(mime) = media::selected_format(&mime_types) else {
                    continue;
                };
                let (read, request) = mpsc::channel::<ClipboardReply>();
                if send.send(read).is_err() {
                    break;
                }
                // The exact offer stays borrowed from the watcher until the shell approves or skips it.
                if let Ok(reply) = request.recv() {
                    let result = offer
                        .receive(mime)
                        .map_err(other)
                        .and_then(media::read_pipe)
                        .and_then(|bytes| media::decode(mime, bytes));
                    let _ = reply.send(result);
                }
            }
        });
        Ok(Self {
            events,
            pending: None,
            cancel,
        })
    }

    pub(super) fn poll(&mut self) -> io::Result<bool> {
        self.pending.take();
        match self.events.try_recv() {
            Ok(request) => {
                self.pending = Some(request);
                Ok(true)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(false),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(io::Error::other("Wayland clipboard watcher disconnected"))
            }
        }
    }

    pub(super) fn read(&mut self) -> io::Result<Option<ClipboardContent>> {
        let Some(request) = self.pending.take() else {
            return Ok(None);
        };
        let (reply, result) = mpsc::channel();
        request.send(reply).map_err(other)?;
        result.recv().map_err(other)?.map(Some)
    }

    pub(super) fn write(&self, content: &ClipboardContent) -> io::Result<()> {
        let (mime, bytes) = media::encode(content)?;
        let mut sources = vec![
            source(mime, bytes.clone()),
            source(media::LOCAL_WRITE, vec![1]),
        ];
        if mime == media::TEXT {
            sources.push(source("text/plain", bytes.clone()));
            sources.push(source("UTF8_STRING", bytes));
        }
        Options::new().copy_multi(sources).map_err(other)
    }
}

impl Drop for Wayland {
    fn drop(&mut self) {
        self.pending.take();
        self.cancel.cancel();
    }
}

fn source(mime: &str, bytes: Vec<u8>) -> MimeSource {
    MimeSource {
        source: Source::Bytes(bytes.into_boxed_slice()),
        mime_type: MimeType::Specific(mime.into()),
    }
}
