//! The single mutable cell holding [`AppState`].

use std::sync::{Arc, Mutex, MutexGuard};

use crate::state::{project_with, AppState, Sections};
use crate::AppWindow;

struct StoreInner {
    current: AppState,
    /// Last state written to the window; `None` before the first render.
    projected: Option<AppState>,
    /// Sections the next render must rewrite. Kept under the same lock as
    /// `current`, so a resync that races a render is carried into the next
    /// render instead of being overwritten.
    forced: Sections,
}

/// Any thread may submit transitions; projection happens on the UI thread.
pub struct Store {
    inner: Mutex<StoreInner>,
    ui: slint::Weak<AppWindow>,
}

impl Store {
    pub fn new(ui: slint::Weak<AppWindow>, initial: AppState) -> Self {
        Self {
            inner: Mutex::new(StoreInner {
                current: initial,
                projected: None,
                forced: Sections::NONE,
            }),
            ui,
        }
    }

    fn lock(&self) -> MutexGuard<'_, StoreInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn snapshot(&self) -> AppState {
        self.lock().current.clone()
    }

    pub fn update(self: &Arc<Self>, transition: impl FnOnce(&AppState) -> AppState) {
        {
            let mut inner = self.lock();
            inner.current = transition(&inner.current);
        }
        self.schedule_render();
    }

    /// Atomic check-and-set: the transition either commits or explains why
    /// not, with no other update in between.
    pub fn try_update<E>(
        self: &Arc<Self>,
        transition: impl FnOnce(&AppState) -> Result<AppState, E>,
    ) -> Result<(), E> {
        {
            let mut inner = self.lock();
            inner.current = transition(&inner.current)?;
        }
        self.schedule_render();
        Ok(())
    }

    /// Re-project every field, undoing optimistic UI edits.
    pub fn resync(self: &Arc<Self>) {
        self.resync_sections(Sections::ALL);
    }

    /// Rewrite the two-way properties of `sections` on the next render, even
    /// when their state values did not change.
    pub fn resync_sections(self: &Arc<Self>, sections: Sections) {
        if sections.is_empty() {
            return;
        }
        {
            let mut inner = self.lock();
            inner.forced = inner.forced | sections;
        }
        self.schedule_render();
    }

    fn schedule_render(self: &Arc<Self>) {
        let store = Arc::clone(self);
        // Fails only when the event loop has gone away.
        let _ = self.ui.upgrade_in_event_loop(move |ui| store.render(&ui));
    }

    /// Project pending changes. UI thread only.
    pub fn render(&self, ui: &AppWindow) {
        let (old, new, forced) = {
            let mut inner = self.lock();
            let forced = std::mem::take(&mut inner.forced);
            let old = if forced == Sections::ALL {
                None
            } else {
                inner.projected.clone()
            };
            (old, inner.current.clone(), forced)
        };
        if forced.is_empty() && old.as_ref() == Some(&new) {
            return;
        }
        project_with(ui, old.as_ref(), &new, forced);
        self.lock().projected = Some(new);
    }
}
