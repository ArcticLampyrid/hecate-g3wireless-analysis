//! Desktop integration: native file picker (`rfd`) and clipboard (`arboard`).

use std::cell::RefCell;
use std::path::PathBuf;

use i18n_embed_fl::fl;

use crate::i18n::{self, Locale};

/// Ask the desktop for a `.ufw` path, titled in `locale`; `None` when
/// cancelled or when no dialog backend (portal, display server) is
/// available. Blocking: call it off the UI thread.
pub fn pick_ufw_file(locale: Locale) -> Option<PathBuf> {
    let l = i18n::loader(locale);
    rfd::FileDialog::new()
        .set_title(fl!(l, "file-picker-title"))
        .add_filter(fl!(l, "file-picker-firmware"), &["ufw"])
        .add_filter(fl!(l, "file-picker-all"), &["*"])
        .pick_file()
}

/// One-line, bounded error text for the status bar.
pub(super) fn short_error(error: &impl std::fmt::Display) -> String {
    const LIMIT: usize = 80;
    let text = error.to_string();
    let line = text.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(LIMIT) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

/// Process-lifetime clipboard owner. On X11 and Wayland the copied text is
/// served by the owner, so the handle lives as long as the controller.
#[derive(Default)]
pub(super) struct Clipboard {
    handle: RefCell<Option<arboard::Clipboard>>,
}

impl Clipboard {
    /// Copy `text`; the error is a single short line.
    pub(super) fn copy(&self, text: &str) -> Result<(), String> {
        let mut handle = self.handle.borrow_mut();
        if handle.is_none() {
            *handle = Some(arboard::Clipboard::new().map_err(|error| short_error(&error))?);
        }
        let result = handle
            .as_mut()
            .map_or(Ok(()), |clipboard| clipboard.set_text(text.to_owned()));
        result.map_err(|error| {
            // A broken connection is reopened on the next attempt.
            *handle = None;
            short_error(&error)
        })
    }
}
