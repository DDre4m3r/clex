use std::io;

use clipboard_rs::{Clipboard, ClipboardContent as X11Content, ClipboardContext};
use shared::{ClipboardContent, ClipboardSource};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{Atom, AtomEnum, ConnectionExt as _, Window},
    },
    rust_connection::RustConnection,
};

use super::{media, other, process_source};

pub(super) struct X11 {
    clipboard: ClipboardContext,
    x: RustConnection,
    root: Window,
    selection: Atom,
    active_window: Atom,
    window_pid: Atom,
    owner: Window,
}

impl X11 {
    pub(super) fn new() -> io::Result<Self> {
        let (x, screen) = x11rb::connect(None).map_err(other)?;
        let root = x.setup().roots[screen].root;
        let selection = atom(&x, b"CLIPBOARD")?;
        let active_window = atom(&x, b"_NET_ACTIVE_WINDOW")?;
        let window_pid = atom(&x, b"_NET_WM_PID")?;
        x.xfixes_query_version(5, 0)
            .map_err(other)?
            .reply()
            .map_err(other)?;
        x.xfixes_select_selection_input(
            root,
            selection,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )
        .map_err(other)?
        .check()
        .map_err(other)?;
        let clipboard = ClipboardContext::new().map_err(other)?;
        Ok(Self {
            clipboard,
            x,
            root,
            selection,
            active_window,
            window_pid,
            owner: 0,
        })
    }

    pub(super) fn poll(&mut self) -> io::Result<bool> {
        if self.consume_selection_events()? && self.owner != 0 {
            Ok(self.mime()?.is_some())
        } else {
            Ok(false)
        }
    }

    fn consume_selection_events(&mut self) -> io::Result<bool> {
        let mut changed = false;
        while let Some(event) = self.x.poll_for_event().map_err(other)? {
            if let Event::XfixesSelectionNotify(event) = event
                && event.selection == self.selection
            {
                changed = true;
                self.owner = event.owner;
            }
        }
        Ok(changed)
    }

    fn mime(&self) -> io::Result<Option<&'static str>> {
        Ok(media::selected_format(
            &self.clipboard.available_formats().map_err(other)?,
        ))
    }

    pub(super) fn read(&mut self) -> io::Result<Option<ClipboardContent>> {
        if self.consume_selection_events()? {
            return Ok(None);
        }
        let owner = self
            .x
            .get_selection_owner(self.selection)
            .map_err(other)?
            .reply()
            .map_err(other)?
            .owner;
        if owner == 0 || owner != self.owner {
            return Ok(None);
        }
        let Some(mime) = self.mime()? else {
            return Ok(None);
        };
        let data = self.clipboard.get_buffer(mime).map_err(other)?;
        if self.consume_selection_events()? {
            return Ok(None);
        }
        media::decode(mime, data).map(Some)
    }

    pub(super) fn write(&self, content: &ClipboardContent) -> io::Result<()> {
        let (mime, bytes) = media::encode(content)?;
        let mut data = vec![X11Content::Other(media::LOCAL_WRITE.into(), vec![1])];
        if mime == media::TEXT {
            data.push(X11Content::Text(String::from_utf8(bytes).map_err(other)?));
        } else {
            data.push(X11Content::Other(mime.into(), bytes));
        }
        self.clipboard.set(data).map_err(other)
    }

    pub(super) fn source(&self) -> Option<ClipboardSource> {
        let pid = self.pid(self.owner).or_else(|| {
            let window = self.property(self.root, self.active_window, AtomEnum::WINDOW)?;
            self.pid(window)
        })?;
        process_source(pid)
    }

    fn pid(&self, window: Window) -> Option<u32> {
        self.property(window, self.window_pid, AtomEnum::CARDINAL)
    }

    fn property(&self, window: Window, atom: Atom, kind: AtomEnum) -> Option<u32> {
        let reply = self
            .x
            .get_property(false, window, atom, kind, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        reply.value32()?.next().filter(|value| *value != 0)
    }
}

fn atom(x: &RustConnection, name: &[u8]) -> io::Result<Atom> {
    Ok(x.intern_atom(false, name)
        .map_err(other)?
        .reply()
        .map_err(other)?
        .atom)
}
