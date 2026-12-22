//! Bluetooth control actions.

use std::sync::Arc;

use super::backends::{bt_target, run_bt, BtBackend, BtLink, BtRequest, BtTarget, ExclusiveGuard};
use super::store::Store;
use super::telemetry::{apply_bt_readout, read_bt_state, readback_status};
use super::Controller;
use crate::bluetooth as bt;
use crate::common::PromptVolume;
use crate::message::{
    Action, ActionSuccess, ActionWarning, InputError, PreconditionError, StatusMessage,
};
use crate::state::{
    eq_bands_from_settings, eq_settings_from_bands, AppState, BluetoothSessionState,
    ConnectedDevice, DeviceKind, DeviceStatus, EqBand, ExclusiveOp, Sections,
};

pub(super) fn refresh_bluetooth_job(store: &Arc<Store>, backend: &mut BtBackend, target: BtTarget) {
    let request = BtRequest {
        target,
        action: Action::RefreshBluetooth,
        sections: Sections::BLUETOOTH,
        disruptive: false,
    };
    run_bt(
        store,
        backend,
        &request,
        read_bt_state,
        |state, target, readout| {
            apply_bt_readout(state, Some(&target.device_id), &readout, target.link)
        },
    );
}

/// State after a command that drops the link: the entry stays listed but no
/// longer counts as online until a scan sees it connected again.
fn link_dropped(state: &AppState, target: &BtTarget, action: Action) -> AppState {
    AppState {
        bluetooth: BluetoothSessionState {
            connected: false,
            ..state.bluetooth.clone()
        },
        ..state.map_device_by_id(&target.device_id, |d| ConnectedDevice {
            online: false,
            ..d.with_status(DeviceStatus::Disconnected)
        })
    }
    .with_status(ActionSuccess::LinkDropped(action))
}

impl Controller {
    /// Resolve the Bluetooth target, or warn and reconcile `sections`.
    fn bt_request(
        &self,
        action: Action,
        sections: Sections,
        disruptive: bool,
    ) -> Option<BtRequest> {
        let Some(target) = bt_target(&self.store.snapshot()) else {
            self.store.resync_sections(sections);
            self.report(PreconditionError::DeviceMissing(DeviceKind::Bluetooth));
            return None;
        };
        self.report(StatusMessage::InProgress(action));
        Some(BtRequest {
            target,
            action,
            sections,
            disruptive,
        })
    }

    fn bt_task<T: Send + 'static>(
        &self,
        action: Action,
        sections: Sections,
        op: impl FnOnce(&mut bt::Client<BtLink>) -> Result<T, bt::TransportError> + Send + 'static,
        on_ok: impl FnOnce(&AppState, &BtTarget, T) -> AppState + Send + 'static,
    ) {
        if let Some(request) = self.bt_request(action, sections, false) {
            self.submit_bt(move |backend, store| run_bt(store, backend, &request, op, on_ok));
        }
    }

    /// Command that drops the link, under the exclusive slot. `wait` delays
    /// it until another worker's step has run. Returns whether it was queued.
    pub(super) fn bt_disruptive(
        &self,
        action: Action,
        op_kind: ExclusiveOp,
        wait: Option<std::sync::mpsc::Receiver<()>>,
        op: impl FnOnce(&mut bt::Client<BtLink>) -> Result<(), bt::TransportError> + Send + 'static,
    ) -> bool {
        let Some(request) = self.bt_request(action, Sections::NONE, true) else {
            return false;
        };
        let guard = match ExclusiveGuard::acquire(&self.store, op_kind) {
            Ok(guard) => guard,
            Err(reason) => {
                self.report(reason);
                return false;
            }
        };
        self.submit_bt(move |backend, store| {
            if let Some(wait) = wait {
                // Err means the other step was dropped; proceed either way.
                let _ = wait.recv();
            }
            run_bt(store, backend, &request, op, |s, target, ()| {
                link_dropped(s, target, action)
            });
            drop(guard);
        });
        true
    }

    /// Verified setter: the readback, not the ACK, decides the outcome.
    /// `done` is the success event.
    fn bt_setting<T: PartialEq + std::fmt::Debug + Send + 'static>(
        &self,
        action: Action,
        done: ActionSuccess,
        sections: Sections,
        op: impl FnOnce(&mut bt::Client<BtLink>) -> Result<bt::Readback<T>, bt::TransportError>
            + Send
            + 'static,
        apply: impl FnOnce(&BluetoothSessionState, &T) -> BluetoothSessionState + Send + 'static,
    ) {
        self.bt_task(action, sections, op, move |state, _, readback| {
            AppState {
                bluetooth: apply(&state.bluetooth, readback.observed()),
                ..state.clone()
            }
            .with_status(readback_status(action, done, &readback))
        });
    }

    pub(super) fn refresh_bluetooth(&self) {
        if let Some(request) = self.bt_request(Action::RefreshBluetooth, Sections::BLUETOOTH, false)
        {
            self.submit_bt(move |backend, store| {
                refresh_bluetooth_job(store, backend, request.target)
            });
        }
    }

    pub(super) fn rename_bluetooth(&self, name: String) {
        let name = name.trim().to_owned();
        if name.is_empty() || name.len() > bt::DEVICE_NAME_LIMIT {
            self.store.resync_sections(Sections::BT_NAME);
            return self.report(InputError::InvalidDeviceName {
                limit: bt::DEVICE_NAME_LIMIT,
            });
        }
        self.bt_setting(
            Action::RenameDevice,
            ActionSuccess::DeviceRenamed(name.clone()),
            Sections::BT_NAME,
            move |client| client.rename(&name),
            |bt, observed| BluetoothSessionState {
                device_name: Some(observed.clone()),
                ..bt.clone()
            },
        );
    }

    pub(super) fn set_bt_scene(&self, value: i32) {
        let Ok(scene) = u8::try_from(value)
            .map_err(drop)
            .and_then(|v| bt::SceneMode::try_from(v).map_err(drop))
        else {
            self.store.resync_sections(Sections::BT_SETTINGS);
            return self.report(InputError::UnknownSoundMode(value));
        };
        self.bt_setting(
            Action::SetSceneMode,
            ActionSuccess::SceneModeSet(scene),
            Sections::BT_SETTINGS,
            move |client| client.set_scene_mode(scene),
            |bt, observed| BluetoothSessionState {
                scene_mode: observed.byte(),
                ..bt.clone()
            },
        );
    }

    pub(super) fn set_bt_eq_preset(&self, value: i32) {
        let Ok(preset) = u8::try_from(value)
            .map_err(drop)
            .and_then(|v| bt::EqPreset::try_from(v).map_err(drop))
        else {
            self.store.resync_sections(Sections::BT_SETTINGS);
            return self.report(InputError::UnknownEqPreset(value));
        };
        self.bt_setting(
            Action::SetEqPreset,
            ActionSuccess::EqPresetSet(preset),
            Sections::BT_SETTINGS,
            move |client| client.set_eq_preset(preset),
            |bt, observed| BluetoothSessionState {
                eq_preset: observed.byte(),
                ..bt.clone()
            },
        );
    }

    pub(super) fn edit_eq_band(&self, index: i32, gain: i32, q: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let gain = gain.clamp(
            -i32::from(EqBand::GAIN_LIMIT_DB),
            i32::from(EqBand::GAIN_LIMIT_DB),
        ) as i16;
        let q = q.clamp(1, 255) as u8;
        self.store.update(|s| AppState {
            bluetooth: s.bluetooth.with_band_edit(index, gain, q),
            ..s.clone()
        });
    }

    /// Bulk custom-EQ write with readback, then the custom preset so the
    /// headset plays the curve, verified by the preset readback.
    pub(super) fn apply_custom_eq(&self) {
        let state = self.store.snapshot();
        let settings = match eq_settings_from_bands(
            &state.bluetooth.eq_bands,
            state.bluetooth.eq_readback.as_ref(),
        ) {
            Ok(settings) => settings,
            Err(error) => {
                self.store.resync_sections(Sections::BT_EQ);
                return self.report(error);
            }
        };
        self.bt_task(
            Action::ApplyCustomEq,
            Sections::BT_EQ | Sections::BT_SETTINGS,
            move |client| {
                let applied = client.set_custom_eq(&settings)?;
                let preset = client.set_eq_preset(bt::EqPreset::Custom)?;
                Ok((applied, preset))
            },
            |state, _, (applied, preset)| {
                let message: StatusMessage = match (applied.bands_confirmed(), preset.confirmed()) {
                    (true, true) => ActionSuccess::CustomEqApplied.into(),
                    (false, _) => ActionWarning::CustomEqPartial.into(),
                    (true, false) => {
                        ActionWarning::CustomEqPresetDiffers(*preset.observed()).into()
                    }
                };
                AppState {
                    bluetooth: BluetoothSessionState {
                        eq_bands: eq_bands_from_settings(applied.observed()),
                        eq_readback: Some(applied.observed().clone()),
                        eq_preset: preset.observed().byte(),
                        ..state.bluetooth.clone()
                    },
                    ..state.clone()
                }
                .with_status(message)
            },
        );
    }

    pub(super) fn reset_custom_eq(&self) {
        self.bt_task(
            Action::ResetCustomEq,
            Sections::BT_EQ,
            |client| client.reset_custom_eq(),
            |state, _, settings| {
                AppState {
                    bluetooth: BluetoothSessionState {
                        eq_bands: eq_bands_from_settings(&settings),
                        eq_readback: Some(settings),
                        ..state.bluetooth.clone()
                    },
                    ..state.clone()
                }
                .with_status(ActionSuccess::CustomEqReset)
            },
        );
    }

    /// Sent once per slider gesture or preset; a value equal to the last
    /// readback is not sent again.
    pub(super) fn set_bt_prompt_volume(&self, value: i32) {
        let volume = PromptVolume::saturating(value);
        if self.store.snapshot().bluetooth.prompt_volume == volume.level() {
            return self.store.resync_sections(Sections::BT_SETTINGS);
        }
        self.bt_setting(
            Action::SetPromptVolume,
            ActionSuccess::PromptVolumeSet(volume.level()),
            Sections::BT_SETTINGS,
            move |client| client.set_prompt_volume(volume),
            |bt, observed| BluetoothSessionState {
                prompt_volume: observed.level(),
                ..bt.clone()
            },
        );
    }

    pub(super) fn set_bt_shutdown(&self, minutes: i32) {
        let timer = bt::ShutdownTimer::minutes(minutes.clamp(0, i32::from(u16::MAX)) as u16);
        if !timer.is_advertised() {
            self.store.resync_sections(Sections::BT_SETTINGS);
            return self.report(InputError::UnsupportedAutoOff(minutes));
        }
        self.bt_setting(
            Action::SetAutoOff,
            ActionSuccess::AutoOffSet(timer.as_minutes()),
            Sections::BT_SETTINGS,
            move |client| {
                if timer.is_off() {
                    client.cancel_shutdown_timer()
                } else {
                    client.set_shutdown_timer(timer)
                }
            },
            |bt, observed| BluetoothSessionState {
                shutdown_minutes: observed.as_minutes(),
                ..bt.clone()
            },
        );
    }
}
