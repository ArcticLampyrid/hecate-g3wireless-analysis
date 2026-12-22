//! USB headset and dongle actions (HID).

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::backends::{
    delivery, hid_error, rediscover_usb, require_ack, run_hid, After, ExclusiveGuard, HidRequest,
    HidTarget, UsbBackend,
};
use super::discovery::{uboot_inventory, wait_for_uboot};
use super::store::Store;
use super::telemetry::{apply_headset_telemetry, apply_dongle_telemetry};
use super::{ConfirmAction, Controller};
use crate::hid;
use crate::message::{
    Action, ActionSuccess, ActionWarning, InputError, PreconditionError, StatusMessage, UiError,
};
use crate::state::{
    auto_off_from_ui, clamp_prompt_volume, AppState, DeviceKind, DeviceLocator, ExclusiveOp,
    FirmwareSessionState, FirmwareTarget, FlashLogEntry, HeadsetSessionState, HidAudioSettings,
    DongleSessionState, Sections, SoundProfile,
};

/// Sections a write to `target`'s audio settings reconciles.
const fn audio_sections(target: HidTarget) -> Sections {
    match target {
        HidTarget::Headset => Sections::HEADSET_AUDIO,
        HidTarget::Dongle => Sections::REMOTE_AUDIO,
    }
}

pub(super) fn refresh_headset_job(
    store: &Arc<Store>,
    backend: &mut UsbBackend,
    request: &HidRequest,
) {
    run_hid(
        store,
        backend,
        request,
        |hid, _| hid.refresh_headset_telemetry().map_err(hid_error),
        |state, id, telemetry| apply_headset_telemetry(state, id, &telemetry),
    );
}

pub(super) fn refresh_dongle_job(
    store: &Arc<Store>,
    backend: &mut UsbBackend,
    request: &HidRequest,
) {
    run_hid(
        store,
        backend,
        request,
        |hid, _| hid.refresh_dongle_telemetry().map_err(hid_error),
        |state, id, telemetry| apply_dongle_telemetry(state, id, &telemetry),
    );
}

/// Telemetry read of the selected USB entry, run inline on the USB worker
/// after a scan.
pub(super) fn auto_refresh_usb(
    store: &Arc<Store>,
    backend: &mut UsbBackend,
    state: &AppState,
    kind: DeviceKind,
) {
    if state.busy.exclusive.is_some_and(|op| op.blocks_usb()) {
        return;
    }
    match kind {
        DeviceKind::UsbHeadset => refresh_headset_job(
            store,
            backend,
            &HidRequest::new(
                state,
                HidTarget::Headset,
                Action::RefreshHeadset,
                Sections::NONE,
            ),
        ),
        DeviceKind::UsbDongle => refresh_dongle_job(
            store,
            backend,
            &HidRequest::new(
                state,
                HidTarget::Dongle,
                Action::RefreshDongle,
                Sections::NONE,
            ),
        ),
        DeviceKind::Bluetooth | DeviceKind::Uboot => {}
    }
}

/// `firmware` aimed at `target`, with the selected source inspected and
/// pinned unless it is already approved.
fn prepared_firmware(
    firmware: &FirmwareSessionState,
    target: FirmwareTarget,
) -> FirmwareSessionState {
    let firmware = firmware.with_source(target, firmware.use_bundled, firmware.custom_path.clone());
    if firmware.approved().is_some() {
        return firmware;
    }
    let (ufw, inspected) = super::firmware::inspect_and_pin(&firmware.source());
    FirmwareSessionState {
        ufw,
        inspected,
        ..firmware
    }
}

/// Failure status of `request`.
fn failed(request: &HidRequest, error: UiError) -> StatusMessage {
    StatusMessage::Failed {
        action: request.action,
        error,
    }
}

/// Send a disruptive HID command and run its follow-up on the USB worker.
fn run_hid_disruptive(
    store: &Arc<Store>,
    backend: &mut UsbBackend,
    request: &HidRequest,
    op: impl FnOnce(
        &mut hid::HidTransport,
        hid::DeviceRole,
    ) -> Result<hid::DeliveryReport, hid::TransportError>,
    after: After,
) {
    // Inventory UBOOT targets first, so the handoff picks the new one only.
    let before = match after {
        After::AwaitUboot(_) => match uboot_inventory() {
            Ok(before) => Some(before),
            Err(error) => return store.update(|s| s.with_status(failed(request, error))),
        },
        _ => None,
    };
    let target = request.target;
    let report = match backend.with_hid(&request.selection, target.role(), |hid| {
        op(hid, target.role()).map_err(hid_error)
    }) {
        Ok(report) => report,
        Err(error) => return store.update(|s| s.with_status(failed(request, error))),
    };
    let outcome = StatusMessage::Delivered {
        action: request.action,
        delivery: delivery(&report),
    };
    store.update(|s| s.with_status(outcome.clone()));
    match (after, before) {
        (After::Rediscover, _) => {
            thread::sleep(Duration::from_millis(2500));
            rediscover_usb(store, backend);
            // A dongle command can change the 2.4G link; read it again so
            // the remote controls follow, then restore the command's outcome.
            let state = store.snapshot();
            if target == HidTarget::Dongle && state.has(DeviceKind::UsbDongle) {
                refresh_dongle_job(
                    store,
                    backend,
                    &HidRequest::new(&state, target, Action::RefreshDongle, Sections::NONE),
                );
                store.update(|s| s.with_status(outcome));
            }
        }
        (After::AwaitUboot(firmware_target), Some(before)) => {
            backend.reset();
            store.update(|s| s.with_status(StatusMessage::WaitingForUboot));
            let outcome = wait_for_uboot(&before, Duration::from_secs(20));
            rediscover_usb(store, backend);
            // Inspect the image off the store lock, so the selected UBOOT
            // entry is ready to flash at once.
            let prepared = outcome
                .is_ok()
                .then(|| prepared_firmware(&store.snapshot().firmware, firmware_target));
            store.update(|s| match (&outcome, &prepared) {
                (Ok(path), Some(prepared)) => {
                    let id = s
                        .devices
                        .iter()
                        .find(
                            |d| matches!(&d.locator, DeviceLocator::Uboot { path: p } if p == path),
                        )
                        .map(|d| d.id.clone())
                        .unwrap_or_default();
                    let retargeted = s.firmware.with_source(
                        firmware_target,
                        s.firmware.use_bundled,
                        s.firmware.custom_path.clone(),
                    );
                    // A source edited during the inspection keeps its own state.
                    let firmware = if retargeted.source() == prepared.source() {
                        FirmwareSessionState {
                            ufw: prepared.ufw.clone(),
                            inspected: prepared.inspected.clone(),
                            ..retargeted.with_log(FlashLogEntry::Validated {
                                source: prepared.source(),
                                verdict: prepared.ufw.verdict(),
                            })
                        }
                    } else {
                        retargeted
                    };
                    let message: StatusMessage = if firmware.approved().is_some() {
                        ActionSuccess::UbootReady.into()
                    } else {
                        ActionWarning::UbootFirmwareNotReady(firmware.ufw.verdict()).into()
                    };
                    AppState {
                        firmware,
                        ..s.with_selected(&id)
                    }
                    .with_status(message)
                }
                (Err(error), _) => s.with_status(ActionWarning::UbootHandoffFailed(error.clone())),
                (Ok(_), None) => s.clone(),
            });
        }
        _ => {}
    }
}

impl Controller {
    /// Refuse USB work while an exclusive transition owns the bus.
    fn usb_blocked(&self, state: &AppState, sections: Sections) -> bool {
        match state.busy.exclusive.filter(|op| op.blocks_usb()) {
            Some(op) => {
                self.store.resync_sections(sections);
                self.report(PreconditionError::UsbPaused(op));
                true
            }
            None => false,
        }
    }

    /// Check that `target` is attached and the bus is free, then build its
    /// request.
    fn hid_request(
        &self,
        target: HidTarget,
        action: Action,
        sections: Sections,
    ) -> Option<HidRequest> {
        let state = self.store.snapshot();
        if self.usb_blocked(&state, sections) {
            return None;
        }
        if !state.has(target.kind()) {
            self.store.resync_sections(sections);
            self.report(PreconditionError::DeviceMissing(target.kind()));
            return None;
        }
        let request = HidRequest::new(&state, target, action, sections);
        self.report(StatusMessage::InProgress(action));
        Some(request)
    }

    /// Queue a HID operation; `on_ok` folds its result into the state.
    fn hid_task<T: Send + 'static>(
        &self,
        target: HidTarget,
        action: Action,
        sections: Sections,
        op: impl FnOnce(&mut hid::HidTransport, hid::DeviceRole) -> Result<T, UiError> + Send + 'static,
        on_ok: impl FnOnce(&AppState, Option<&str>, T) -> AppState + Send + 'static,
    ) {
        if let Some(request) = self.hid_request(target, action, sections) {
            self.submit_usb(move |backend, store| run_hid(store, backend, &request, op, on_ok));
        }
    }

    /// Acknowledged write-only setting. `apply` records what the views keep
    /// (identity for plain commands); `done` is the success event.
    fn hid_setting(
        &self,
        target: HidTarget,
        action: Action,
        done: ActionSuccess,
        op: impl FnOnce(&mut hid::HidTransport, hid::DeviceRole) -> Result<hid::Ack, hid::TransportError>
            + Send
            + 'static,
        apply: impl FnOnce(&HidAudioSettings) -> HidAudioSettings + Send + 'static,
    ) {
        self.hid_task(
            target,
            action,
            audio_sections(target),
            move |hid, role| op(hid, role).map_err(hid_error).and_then(require_ack),
            move |state, _, ()| {
                let next = match target {
                    HidTarget::Headset => AppState {
                        headset: HeadsetSessionState {
                            audio: apply(&state.headset.audio),
                            ..state.headset.clone()
                        },
                        ..state.clone()
                    },
                    HidTarget::Dongle => AppState {
                        dongle: DongleSessionState {
                            remote: apply(&state.dongle.remote),
                            ..state.dongle.clone()
                        },
                        ..state.clone()
                    },
                };
                next.with_status(done)
            },
        );
    }

    /// Disruptive command under the exclusive slot; a UBOOT handoff holds it
    /// until the new device appears.
    pub(super) fn hid_disruptive(
        &self,
        target: HidTarget,
        action: Action,
        op: impl FnOnce(
                &mut hid::HidTransport,
                hid::DeviceRole,
            ) -> Result<hid::DeliveryReport, hid::TransportError>
            + Send
            + 'static,
        after: After,
    ) {
        let op_kind = match after {
            After::AwaitUboot(_) => ExclusiveOp::UbootHandoff,
            _ => ExclusiveOp::HidCommand,
        };
        let Some(request) = self.hid_request(target, action, Sections::NONE) else {
            return;
        };
        let guard = match ExclusiveGuard::acquire(&self.store, op_kind) {
            Ok(guard) => guard,
            Err(reason) => return self.report(reason),
        };
        self.submit_usb(move |backend, store| {
            run_hid_disruptive(store, backend, &request, op, after);
            drop(guard);
        });
    }

    /// Queue the dongle half of a coordinated binding; `done` fires when it
    /// has run (or could not be queued).
    pub(super) fn dongle_pairing_then(&self, done: std::sync::mpsc::Sender<()>) {
        let action = Action::Confirmed(ConfirmAction::DonglePairing);
        let Some(request) = self.hid_request(HidTarget::Dongle, action, Sections::NONE) else {
            return;
        };
        self.submit_usb(move |backend, store| {
            run_hid_disruptive(
                store,
                backend,
                &request,
                |hid, ch| hid.enter_pairing(ch),
                After::Nothing,
            );
            let _ = done.send(());
        });
    }

    // -- USB headset and remote headset settings ---------------------------------

    pub(super) fn refresh_headset(&self) {
        if let Some(request) =
            self.hid_request(HidTarget::Headset, Action::RefreshHeadset, Sections::NONE)
        {
            self.submit_usb(move |backend, store| refresh_headset_job(store, backend, &request));
        }
    }

    /// Plain command: `06 02` / `06 03` only make the headset announce the
    /// mode; the onboard EQ preset and gate stay unchanged.
    pub(super) fn set_sound_profile(&self, target: HidTarget, value: i32) {
        let Some(profile) = SoundProfile::from_ui(value) else {
            return self.report(InputError::UnknownSoundMode(value));
        };
        let mode = match profile {
            SoundProfile::Balanced => hid::SoundMode::Balanced,
            SoundProfile::Fps => hid::SoundMode::Fps,
        };
        self.hid_setting(
            target,
            Action::TriggerSoundPrompt(profile),
            ActionSuccess::SoundPromptTriggered(profile),
            move |hid, role| hid.set_sound_mode(role, mode),
            |audio| *audio,
        );
    }

    /// Plain command: HID cannot read the onboard sound selection back.
    pub(super) fn set_onboard_sound(&self, target: HidTarget, on: bool) {
        let gate = if on {
            hid::OnboardSoundGate::On
        } else {
            hid::OnboardSoundGate::Off
        };
        self.hid_setting(
            target,
            Action::SetOnboardEq(on),
            ActionSuccess::OnboardEqSet(on),
            move |hid, role| hid.set_onboard_sound_gate(role, gate),
            |audio| *audio,
        );
    }

    /// Sent once per slider gesture or preset; a value equal to the last
    /// acknowledged one is not sent again.
    pub(super) fn set_hid_prompt_volume(&self, target: HidTarget, value: i32) {
        let volume = clamp_prompt_volume(value);
        let state = self.store.snapshot();
        let current = match target {
            HidTarget::Headset => state.headset.audio,
            HidTarget::Dongle => state.dongle.remote,
        };
        if current.prompt_volume == Some(volume.value()) {
            return;
        }
        self.hid_setting(
            target,
            Action::SetPromptVolume,
            ActionSuccess::PromptVolumeSet(volume.value()),
            move |hid, role| hid.set_prompt_volume(role, volume),
            move |_| HidAudioSettings {
                prompt_volume: Some(volume.value()),
            },
        );
    }

    /// Plain command: HID cannot read the auto-off timer back.
    pub(super) fn set_auto_off(&self, target: HidTarget, minutes: i32) {
        let timer = match auto_off_from_ui(minutes) {
            Ok(timer) => timer,
            Err(error) => return self.report(error),
        };
        self.hid_setting(
            target,
            Action::SetAutoOff,
            ActionSuccess::AutoOffSet(u16::from(timer.minutes())),
            move |hid, role| hid.set_auto_off(role, timer),
            |audio| *audio,
        );
    }

    pub(super) fn coordinated_pairing(&self, action: Action) {
        let Some(request) = self.hid_request(HidTarget::Dongle, action, Sections::NONE) else {
            return;
        };
        let guard = match ExclusiveGuard::acquire(&self.store, ExclusiveOp::HidCommand) {
            Ok(guard) => guard,
            Err(reason) => return self.report(reason),
        };
        self.submit_usb(move |backend, store| {
            let result = backend.with_hid(&request.selection, hid::DeviceRole::Dongle, |hid| {
                hid.start_binding().map_err(hid_error)
            });
            store.update(|s| match &result {
                Ok(start) => s.with_status(StatusMessage::PairingStarted {
                    headset: delivery(&start.headset),
                    dongle: delivery(&start.dongle),
                }),
                Err(error) => s.with_status(failed(&request, error.clone())),
            });
            drop(guard);
        });
    }

    // -- USB dongle ------------------------------------------------------------

    pub(super) fn refresh_dongle(&self) {
        if let Some(request) =
            self.hid_request(HidTarget::Dongle, Action::RefreshDongle, Sections::NONE)
        {
            self.submit_usb(move |backend, store| refresh_dongle_job(store, backend, &request));
        }
    }
}
