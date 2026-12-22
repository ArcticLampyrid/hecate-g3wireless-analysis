//! Linux usbcore quirk status, the coordinated port reset and persistent setup.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::backends::{rediscover_usb, ExclusiveGuard, QuirkGuard};
use super::discovery::uboot_inventory;
use super::Controller;
use crate::hid;
use crate::linux_quirk::{self, QuirkError, UsbScan};
use crate::message::{
    Action, ActionSuccess, ActionWarning, QuirkApplyOutcome, QuirkNotice, StatusMessage, UiError,
};
use crate::state::{AppState, ExclusiveOp, LinuxQuirkSessionState, QuirkPortItem};

/// `uboot` lists the attached UBOOT storage nodes: they need no quirk, but
/// the panel names them so an empty `35bb:*` list is not read as "nothing
/// plugged in" while a device waits in its bootloader.
pub fn quirk_state_from_scan(
    previous: &LinuxQuirkSessionState,
    scan: &UsbScan,
    uboot: &[PathBuf],
) -> LinuxQuirkSessionState {
    let quirks = scan.quirks_parameter.clone().unwrap_or_default();
    let has = |pid| {
        linux_quirk::has_quirk_flag(
            &quirks,
            hid::VENDOR_ID,
            pid,
            linux_quirk::CONFIG_INTF_STRINGS_FLAG,
        )
    };
    // Roles and USB port paths only; IDs and descriptors stay out of the
    // window.
    let ports = scan
        .devices
        .iter()
        .map(|device| QuirkPortItem {
            role: device.role,
            sysfs_name: device.sysfs_name.clone(),
            restricted: !device.vendor_descriptor.is_present(),
        })
        .collect();
    if let (None, Some(error)) = (&scan.quirks_parameter, &scan.quirks_error) {
        eprintln!("usbcore quirks: {error}");
    }
    LinuxQuirkSessionState {
        platform_supported: scan.platform_supported,
        scanned: true,
        headset_quirk: has(hid::HEADSET_PRODUCT_ID),
        dongle_quirk: has(hid::DONGLE_PRODUCT_ID),
        ports,
        uboot_paths: uboot.to_vec(),
        // Only an attached device with a missing descriptor is a fault; with
        // none attached the quirk flags alone decide the panel's health.
        descriptors_ok: scan.attached_descriptors_present(),
        usbcore_builtin: previous.usbcore_builtin,
        last_result: previous.last_result.clone(),
    }
}

/// A failed privileged step in user terms; details go to stderr.
fn quirk_error(error: &QuirkError) -> UiError {
    eprintln!("Linux quirk: {error}");
    match error {
        QuirkError::UnsupportedPlatform => UiError::QuirkUnsupportedPlatform,
        QuirkError::ElevationUnavailable => UiError::ElevationUnavailable,
        // pkexec exits with 126 when the dialog is dismissed and 127 when
        // authorization is refused.
        QuirkError::CommandFailed {
            program: "pkexec",
            code: Some(126 | 127),
            ..
        } => UiError::AuthorizationCancelled,
        QuirkError::Io(_) | QuirkError::CommandFailed { .. } => UiError::QuirkCommandFailed,
    }
}

/// Outcome of a successful "fix now" recipe, judged from the rescan.
fn apply_outcome(report: &linux_quirk::ApplyReport) -> QuirkApplyOutcome {
    if report.rescan.devices.is_empty() {
        QuirkApplyOutcome::NoDevices
    } else if report.descriptors_restored() {
        QuirkApplyOutcome::Reconnected
    } else {
        QuirkApplyOutcome::StillRestricted
    }
}

/// Attached UBOOT nodes for the panel; an inventory failure lists none.
fn uboot_paths() -> Vec<PathBuf> {
    uboot_inventory()
        .map(|paths| paths.into_iter().collect())
        .unwrap_or_default()
}

/// Record `notice` on the panel and in the status line.
fn with_quirk_result(state: &AppState, notice: QuirkNotice) -> AppState {
    AppState {
        linux_quirk: LinuxQuirkSessionState {
            last_result: Some(notice.clone()),
            ..state.linux_quirk.clone()
        },
        ..state.with_status(StatusMessage::Quirk(notice))
    }
}

impl Controller {
    pub(super) fn refresh_linux_quirk(&self) {
        let store = Arc::clone(&self.store);
        thread::spawn(move || {
            let scan = linux_quirk::scan();
            let uboot = uboot_paths();
            let usbcore_builtin = linux_quirk::usbcore_builtin();
            store.update(|s| AppState {
                linux_quirk: LinuxQuirkSessionState {
                    usbcore_builtin,
                    ..quirk_state_from_scan(&s.linux_quirk, &scan, &uboot)
                },
                ..s.clone()
            });
        });
    }

    /// The port cycle re-enumerates both devices, so it holds the exclusive
    /// slot and runs on the USB worker, after any queued HID job and never
    /// beside a flash.
    pub(super) fn apply_linux_quirk(&self) {
        let quirk = match QuirkGuard::acquire(&self.store) {
            Ok(guard) => guard,
            Err(reason) => return self.report(reason),
        };
        let exclusive = match ExclusiveGuard::acquire(&self.store, ExclusiveOp::QuirkReset) {
            Ok(guard) => guard,
            Err(reason) => return self.report(reason),
        };
        self.report(StatusMessage::InProgress(Action::ApplyQuirk));
        self.submit_usb(move |backend, store| {
            backend.reset();
            let result = linux_quirk::apply_dynamic_quirk_and_reset_ports();
            let uboot = uboot_paths();
            store.update(|s| match &result {
                Ok(report) => {
                    let next = AppState {
                        linux_quirk: quirk_state_from_scan(&s.linux_quirk, &report.rescan, &uboot),
                        ..s.clone()
                    };
                    with_quirk_result(&next, QuirkNotice::Applied(apply_outcome(report)))
                }
                Err(error) => with_quirk_result(
                    s,
                    QuirkNotice::Failed {
                        action: Action::ApplyQuirk,
                        error: quirk_error(error),
                    },
                ),
            });
            drop(quirk);
            if result.is_ok() {
                thread::sleep(Duration::from_secs(2));
                rediscover_usb(store, backend);
            }
            drop(exclusive);
        });
    }

    pub(super) fn install_linux_config(&self) {
        let guard = match QuirkGuard::acquire(&self.store) {
            Ok(guard) => guard,
            Err(reason) => return self.report(reason),
        };
        self.report(StatusMessage::InProgress(Action::InstallQuirkConfig));
        let store = Arc::clone(&self.store);
        thread::spawn(move || {
            let result = linux_quirk::install_persistent();
            store.update(|s| match &result {
                Ok(_) => with_quirk_result(
                    s,
                    QuirkNotice::Installed {
                        usbcore_builtin: s.linux_quirk.usbcore_builtin == Some(true),
                    },
                ),
                Err(error) => with_quirk_result(
                    s,
                    QuirkNotice::Failed {
                        action: Action::InstallQuirkConfig,
                        error: quirk_error(error),
                    },
                ),
            });
            drop(guard);
        });
    }

    pub(super) fn copy_snippet(&self, snippet: &str) {
        match self.clipboard.copy(snippet) {
            Ok(()) => self.report(ActionSuccess::CopiedToClipboard),
            Err(error) => self.report(ActionWarning::CopyFailed(error)),
        }
    }
}
