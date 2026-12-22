//! UFW inspection, image pinning and UBOOT flashing.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use slint::ComponentHandle;
use std::thread;
use std::time::Duration;

use super::backends::{hid_error, rediscover_usb, ExclusiveGuard, UsbBackend};
use super::confirm::{flash_source_kind, flash_source_role, ConfirmAction};
use super::desktop::pick_ufw_file;
use super::discovery::{hid_selection, uboot_inventory, wait_for_uboot};
use super::store::Store;
use super::Controller;
use crate::hid;
use crate::jieli::loaders::CATALOG;
use crate::jieli::plan::{flash_package, FlashOptions, FlashPhase, FlashProgress, FlashReport};
use crate::jieli::scsi::NativeScsiTransport;
use crate::jieli::ufw::{
    self, Footer, LayoutOptions, PreparationOptions, PreparedPackage, UfwInspection,
};
use crate::message::{Action, ActionSuccess, ActionWarning, InputError, StatusMessage, UiError};
use crate::state::{
    bundled_firmware, AppState, ConnectedDevice, DeviceLocator, ExclusiveOp, FirmwareSessionState,
    FirmwareSource, FirmwareTarget, FlashLogEntry, FlashStage, LoaderInfo, PinnedFirmware,
    UfwFailKind, UfwMetadata, UfwState, VariantInfo,
};
use crate::FirmwareBridge;

// ---------------------------------------------------------------------------
// Inspection
// ---------------------------------------------------------------------------

/// The bytes of `source`; the error is a technical (English) description.
pub fn load_firmware(source: &FirmwareSource) -> Result<Cow<'static, [u8]>, String> {
    match source {
        _ if source.is_unset() => Err("no firmware file selected".to_owned()),
        FirmwareSource::Bundled(target) => Ok(Cow::Borrowed(bundled_firmware(*target))),
        FirmwareSource::Custom(path) => {
            let metadata =
                std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
            if metadata.len() > (ufw::MAX_IMAGE_SIZE as u64) * 4 {
                return Err(format!(
                    "{} is too large ({} bytes)",
                    path.display(),
                    metadata.len()
                ));
            }
            std::fs::read(path)
                .map(Cow::Owned)
                .map_err(|e| format!("{}: {e}", path.display()))
        }
    }
}

/// HECATE.exe programs through its bundled jl_firmware_upgrade_x64.dll 2.2,
/// which writes the `dll22` SDK footer; the generic flasher defaults to none.
pub const HECATE_PREPARATION: PreparationOptions = PreparationOptions {
    layout: LayoutOptions {
        dual_app: true,
        dual_uboot: true,
    },
    footer: Footer::Dll22,
};

/// Prepare a package exactly as HECATE.exe does before programming. The
/// error is technical (English).
pub fn prepare_firmware(bytes: &[u8]) -> Result<PreparedPackage, String> {
    ufw::prepare_ufw(bytes, HECATE_PREPARATION).map_err(|e| e.to_string())
}

/// Full inspection for the CLI; the error is technical (English).
pub fn inspect_firmware_details(source: &FirmwareSource) -> Result<UfwInspection, String> {
    let bytes = load_firmware(source)?;
    ufw::inspect_ufw(&bytes).map_err(|error| error.to_string())
}

/// Structured summary of an inspection.
pub fn summarize_inspection(inspection: &UfwInspection) -> UfwMetadata {
    UfwMetadata {
        chip: inspection.chip.clone(),
        compatible_families: inspection.compatible_families.clone(),
        loaders: inspection
            .compatible_families
            .iter()
            .filter_map(|name| CATALOG.iter().find(|family| family.name == name))
            .map(|family| LoaderInfo {
                family: family.name.to_owned(),
                bytes: family.payload.len(),
            })
            .collect(),
        variants: inspection
            .variants
            .iter()
            .map(|variant| VariantInfo {
                entry: variant.entry.clone(),
                alignment: variant.alignment,
                size: variant.size,
            })
            .collect(),
        payload_bytes: inspection.image_size as usize,
        total_entries: inspection.entries.len(),
        verified_entries: inspection
            .entries
            .iter()
            .filter(|entry| entry.verified)
            .count(),
        eoffset: inspection.eoffset,
        has_flash_params: inspection
            .entries
            .iter()
            .any(|entry| entry.entry.name == "params_flash.bin"),
        preparation_error: inspection.preparation_error.clone(),
    }
}

/// Inspect a source; an approved image is pinned for flashing.
pub fn inspect_and_pin(source: &FirmwareSource) -> (UfwState, Option<PinnedFirmware>) {
    if source.is_unset() {
        return (UfwState::Unset, None);
    }
    let bytes = match load_firmware(source) {
        Ok(bytes) => bytes,
        Err(error) => {
            return (
                UfwState::Failed {
                    kind: UfwFailKind::Unreadable,
                    error,
                },
                None,
            )
        }
    };
    match ufw::inspect_ufw(&bytes) {
        Ok(inspection) => {
            let metadata = summarize_inspection(&inspection);
            let pinned = metadata
                .valid()
                .then(|| PinnedFirmware::new(source.clone(), &bytes));
            (UfwState::Inspected(metadata), pinned)
        }
        Err(error) => (
            UfwState::Failed {
                kind: UfwFailKind::NotAPackage,
                error: error.to_string(),
            },
            None,
        ),
    }
}

pub fn inspect_firmware(source: &FirmwareSource) -> UfwState {
    inspect_and_pin(source).0
}

// ---------------------------------------------------------------------------
// Flashing
// ---------------------------------------------------------------------------

pub fn flash_progress_percent(progress: &FlashProgress) -> u8 {
    let (start, end) = match progress.phase {
        FlashPhase::Discover => (0, 2),
        FlashPhase::RamUpload => (2, 6),
        FlashPhase::RamReadback => (6, 9),
        FlashPhase::RamExecute => (9, 10),
        FlashPhase::Handshake => (10, 11),
        FlashPhase::ProductCheck => (11, 12),
        FlashPhase::Plan => (12, 14),
        FlashPhase::Program => (14, 98),
        FlashPhase::Reset => (98, 99),
        FlashPhase::Complete => (100, 100),
    };
    let fraction = if progress.total == 0 {
        0.0
    } else {
        (progress.completed.min(progress.total) as f64) / (progress.total as f64)
    };
    (f64::from(start) + f64::from(end - start) * fraction).round() as u8
}

/// Log entry of a finished flash; the technical report goes to stderr.
pub(super) fn flash_report_entry(report: &FlashReport) -> FlashLogEntry {
    eprintln!("Flash report: {report:?}");
    FlashLogEntry::Completed {
        image_bytes: report.image_bytes,
        verified: report.flash_verified,
    }
}

#[derive(Debug, Clone)]
struct FlashRequest {
    pinned: PinnedFirmware,
    target: FirmwareTarget,
    uboot_path: Option<PathBuf>,
    selection: hid::DeviceSelection,
}

/// The pinned bytes, after checking that a custom file still holds them.
fn verified_image(pinned: &PinnedFirmware) -> Result<&[u8], UiError> {
    if let FirmwareSource::Custom(path) = &pinned.source {
        let current = load_firmware(&pinned.source).map_err(|error| {
            eprintln!("Firmware: {error}");
            UiError::FirmwareUnreadable(path.clone())
        })?;
        if !pinned.matches(&current) {
            return Err(UiError::FirmwareModified(path.clone()));
        }
    }
    Ok(&pinned.bytes)
}

fn run_flash(
    backend: &mut UsbBackend,
    store: &Arc<Store>,
    request: &FlashRequest,
) -> Result<FlashReport, UiError> {
    let stage = |stage: FlashStage| {
        store.update(move |s| AppState {
            firmware: FirmwareSessionState {
                stage: stage.clone(),
                ..s.firmware.with_log(FlashLogEntry::Stage(stage.clone()))
            },
            ..s.clone()
        })
    };
    stage(FlashStage::PreparingImage);
    let package = prepare_firmware(verified_image(&request.pinned)?).map_err(|error| {
        eprintln!("Firmware preparation: {error}");
        UiError::FirmwareUnusable
    })?;
    let role = flash_source_role(request.target);
    let path = match &request.uboot_path {
        Some(path) => path.clone(),
        None => {
            let before = uboot_inventory()?;
            stage(FlashStage::EnteringUboot(flash_source_kind(request.target)));
            backend.with_hid(&request.selection, role, |hid| {
                hid.enter_bootloader(role).map_err(hid_error)
            })?;
            backend.reset();
            stage(FlashStage::WaitingForUboot);
            wait_for_uboot(&before, Duration::from_secs(30))?
        }
    };
    stage(FlashStage::ConnectingUboot);
    let mut transport = NativeScsiTransport::open(&path).map_err(|error| {
        eprintln!("UBOOT {}: {error}", path.display());
        UiError::UbootAccess
    })?;
    let options = FlashOptions {
        expected_vid: Some(hid::VENDOR_ID),
        expected_pid: Some(role.product_id()),
        ..FlashOptions::default()
    };
    let mut last: Option<(FlashPhase, u8)> = None;
    flash_package(&mut transport, &package, &options, |progress| {
        let percent = flash_progress_percent(&progress);
        if last != Some((progress.phase, percent)) {
            let phase_changed = last.map(|(phase, _)| phase) != Some(progress.phase);
            last = Some((progress.phase, percent));
            store.update(move |s| {
                let firmware = FirmwareSessionState {
                    progress_percent: percent,
                    stage: FlashStage::Phase {
                        phase: progress.phase,
                        completed: progress.completed,
                        total: progress.total,
                    },
                    ..s.firmware.clone()
                };
                AppState {
                    firmware: if phase_changed {
                        firmware.with_log(FlashLogEntry::Phase(progress.phase))
                    } else {
                        firmware
                    },
                    ..s.clone()
                }
            });
        }
    })
    .map_err(|error| {
        eprintln!("Flash: {error}");
        UiError::FlashWrite
    })
}

fn finish_flash(state: &AppState, outcome: &Result<FlashReport, UiError>) -> AppState {
    let firmware = FirmwareSessionState {
        flashing: false,
        ..state.firmware.clone()
    };
    match outcome {
        Ok(report) => AppState {
            firmware: FirmwareSessionState {
                progress_percent: 100,
                stage: FlashStage::Completed,
                ..firmware
            }
            .with_log(flash_report_entry(report)),
            ..state.clone()
        }
        .with_status(ActionSuccess::FlashCompleted),
        Err(error) => AppState {
            firmware: FirmwareSessionState {
                stage: FlashStage::Failed(error.clone()),
                ..firmware.with_log(FlashLogEntry::Failed(error.clone()))
            },
            ..state.clone()
        }
        .with_status(StatusMessage::Failed {
            action: Action::Confirmed(ConfirmAction::StartUfwFlash),
            error: error.clone(),
        }),
    }
}

/// Path of a UBOOT entry, for callers outside the controller.
pub fn uboot_path(device: &ConnectedDevice) -> Option<&Path> {
    match &device.locator {
        DeviceLocator::Uboot { path } => Some(path),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Controller actions
// ---------------------------------------------------------------------------

impl Controller {
    pub(super) fn select_firmware_target(&self, target: FirmwareTarget) {
        self.store.update(|s| AppState {
            firmware: s.firmware.with_source(
                target,
                s.firmware.use_bundled,
                s.firmware.custom_path.clone(),
            ),
            ..s.clone()
        });
        self.inspect_selected_firmware();
    }

    /// The source fields as the window shows them (they are two-way bound and
    /// may be ahead of the store).
    fn window_source_fields(&self, state: &AppState) -> (bool, String) {
        match self.ui.upgrade() {
            Some(ui) => (
                ui.global::<FirmwareBridge>().get_use_bundled_firmware(),
                ui.global::<FirmwareBridge>()
                    .get_custom_ufw_path()
                    .to_string(),
            ),
            None => (
                state.firmware.use_bundled,
                state.firmware.custom_path.clone(),
            ),
        }
    }

    /// Pull the source fields from the window, revoke the previous approval
    /// and inspect off the UI thread.
    pub(super) fn inspect_selected_firmware(&self) {
        let (use_bundled, custom_path) = self.window_source_fields(&self.store.snapshot());
        self.store.update(|s| {
            let firmware = s
                .firmware
                .with_source(s.firmware.target, use_bundled, custom_path);
            let source = firmware.source();
            AppState {
                firmware: FirmwareSessionState {
                    ufw: UfwState::initial(&source),
                    inspected: None,
                    ..firmware
                },
                ..s.clone()
            }
        });
        let source = self.store.snapshot().firmware.source();
        if source.is_unset() {
            return self.report(InputError::FirmwarePathMissing);
        }
        let store = Arc::clone(&self.store);
        thread::spawn(move || {
            let (ufw, pinned) = inspect_and_pin(&source);
            store.update(|s| {
                if s.firmware.source() != source {
                    return s.clone();
                }
                let verdict = ufw.verdict();
                let message: StatusMessage = if ufw.is_valid() {
                    ActionSuccess::FirmwareValidated(source.clone()).into()
                } else {
                    eprintln!("UFW {source:?}: {ufw:?}");
                    StatusMessage::FirmwareRejected(verdict)
                };
                AppState {
                    firmware: FirmwareSessionState {
                        ufw,
                        inspected: pinned,
                        ..s.firmware.with_log(FlashLogEntry::Validated {
                            source: source.clone(),
                            verdict,
                        })
                    },
                    ..s.clone()
                }
                .with_status(message)
            });
        });
    }

    pub(super) fn browse_custom_ufw(&self) {
        let store = Arc::clone(&self.store);
        let ui = self.ui.clone();
        let locale = store.snapshot().locale();
        thread::spawn(move || match pick_ufw_file(locale) {
            Some(path) => {
                let text = path.display().to_string();
                let _ = ui.upgrade_in_event_loop(move |ui| {
                    ui.global::<FirmwareBridge>()
                        .set_use_bundled_firmware(false);
                    ui.global::<FirmwareBridge>()
                        .set_custom_ufw_path(text.into());
                    ui.global::<FirmwareBridge>().invoke_inspect_selected_ufw();
                });
            }
            None => store.update(|s| s.with_status(StatusMessage::NoFirmwareSelected)),
        });
    }

    /// Flash exactly the image the confirmation described. A source edited
    /// since the inspection is re-inspected instead of flashed.
    pub(super) fn start_flash(&self) {
        let state = self.store.snapshot();
        let (use_bundled, custom_path) = self.window_source_fields(&state);
        let current = FirmwareSource::resolve(state.firmware.target, use_bundled, &custom_path);
        let Some(pinned) = state
            .firmware
            .approved()
            .filter(|pinned| pinned.source == current)
            .cloned()
        else {
            self.inspect_selected_firmware();
            return self.report(ActionWarning::FirmwareSourceChanged);
        };
        let guard = match ExclusiveGuard::acquire(&self.store, ExclusiveOp::Flash) {
            Ok(guard) => guard,
            Err(reason) => return self.report(reason),
        };
        let request = FlashRequest {
            pinned,
            target: state.firmware.target,
            uboot_path: state
                .uboot_target()
                .and_then(uboot_path)
                .map(Path::to_path_buf),
            selection: hid_selection(&state),
        };
        self.store.update(|s| AppState {
            firmware: FirmwareSessionState {
                flashing: true,
                progress_percent: 0,
                stage: FlashStage::Preparing,
                ..s.firmware
                    .with_log(FlashLogEntry::Started(request.pinned.source.clone()))
            },
            ..s.with_status(StatusMessage::FlashRunning)
        });
        self.submit_usb(move |backend, store| {
            let outcome = run_flash(backend, store, &request);
            store.update(|s| finish_flash(s, &outcome));
            thread::sleep(Duration::from_secs(3));
            rediscover_usb(store, backend);
            drop(guard);
        });
    }
}
