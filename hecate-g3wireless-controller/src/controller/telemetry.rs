//! Pure mapping of HID telemetry and Bluetooth readouts into [`AppState`].
//!
//! Every function takes the ID of the queried sidebar entry, so a reply
//! updates the device that answered rather than the first of its kind.

use crate::bluetooth as bt;
use crate::hid;
use crate::message::{Action, ActionSuccess, ActionWarning, StatusMessage, TelemetryField};
use crate::state::{
    eq_bands_from_settings, AppState, BluetoothSessionState, BtLinkKind, ConnectedDevice,
    DeviceKind, DeviceStatus, HeadsetSessionState, DongleSessionState, PLACEHOLDER,
};

// ---------------------------------------------------------------------------
// HID
// ---------------------------------------------------------------------------

/// The fields that failed; the technical messages go to stderr.
fn issue_fields(issues: &[hid::TelemetryIssue]) -> Vec<TelemetryField> {
    issues
        .iter()
        .map(|issue| {
            eprintln!("HID {}: {}", issue.field, issue.message);
            issue.field
        })
        .collect()
}

/// Status of a refresh of `device`: done, or the fields that did not answer.
fn refresh_status(
    device: DeviceKind,
    fields: Vec<TelemetryField>,
    done: ActionSuccess,
) -> StatusMessage {
    if fields.is_empty() {
        StatusMessage::Succeeded(done)
    } else {
        StatusMessage::Warning(ActionWarning::PartialRefresh { device, fields })
    }
}

/// Firmware versions are shown as `v1.1.4` on every channel.
pub fn version_text(version: crate::common::FirmwareVersion) -> String {
    format!("v{version}")
}

pub fn apply_headset_telemetry(
    state: &AppState,
    device_id: Option<&str>,
    telemetry: &hid::HeadsetTelemetry,
) -> AppState {
    let info = telemetry.info.as_ref();
    let firmware = info.map(|info| version_text(info.headset_firmware));
    let battery = telemetry.battery_percent();
    let connection = if info.is_some() {
        DeviceStatus::Connected
    } else {
        DeviceStatus::NoResponse
    };
    let headset = HeadsetSessionState {
        firmware: firmware
            .clone()
            .unwrap_or_else(|| state.headset.firmware.clone()),
        battery_percent: battery.or(state.headset.battery_percent),
        mac: telemetry
            .mac
            .map_or_else(|| state.headset.mac.clone(), |mac| mac.to_string()),
        ..state.headset.clone()
    };
    AppState {
        headset,
        ..state.map_device_target(device_id, DeviceKind::UsbHeadset, |device| {
            device
                .with_telemetry(battery, firmware.clone())
                .with_status(connection)
        })
    }
    .with_status(refresh_status(
        DeviceKind::UsbHeadset,
        issue_fields(&telemetry.issues),
        ActionSuccess::HeadsetRefreshed,
    ))
}

pub fn apply_dongle_telemetry(
    state: &AppState,
    device_id: Option<&str>,
    telemetry: &hid::DongleTelemetry,
) -> AppState {
    let linked = telemetry.rf_connected();
    let info = telemetry.info.as_ref().filter(|_| linked);
    let firmware = telemetry
        .firmware
        .map(|version| version_text(version.version()));
    let dongle = DongleSessionState {
        firmware: firmware
            .clone()
            .unwrap_or_else(|| state.dongle.firmware.clone()),
        // Only a linked dongle is asked for the headset MAC; an unlinked
        // one has none to show.
        paired_mac: match telemetry.mac {
            Some(mac) if !mac.is_unlinked() && !telemetry.standalone() => mac.to_string(),
            _ => PLACEHOLDER.to_owned(),
        },
        rf_linked: linked,
        linked_headset_firmware: info.map_or_else(
            || PLACEHOLDER.to_owned(),
            |info| version_text(info.headset_firmware),
        ),
        linked_headset_battery: info.map(hid::CombinedInfo::battery_percent),
        ..state.dongle.clone()
    };
    let device_status = match telemetry.link {
        hid::LinkState::Linked => DeviceStatus::HeadsetConnected,
        hid::LinkState::Unlinked => DeviceStatus::HeadsetDisconnected,
        hid::LinkState::Unknown => DeviceStatus::HeadsetUnknown,
    };
    let message = refresh_status(
        DeviceKind::UsbDongle,
        issue_fields(&telemetry.issues),
        ActionSuccess::DongleRefreshed {
            headset_linked: linked,
        },
    );
    AppState {
        dongle,
        ..state.map_device_target(device_id, DeviceKind::UsbDongle, |device| {
            device
                .with_telemetry(
                    info.map(hid::CombinedInfo::battery_percent),
                    firmware.clone(),
                )
                .with_status(device_status)
        })
    }
    .with_status(message)
}

// ---------------------------------------------------------------------------
// Bluetooth
// ---------------------------------------------------------------------------

/// Everything one Bluetooth refresh could read.
#[derive(Debug, Clone, Default)]
pub struct BtReadout {
    pub firmware: Option<bt::FirmwareVersion>,
    pub battery: Option<u8>,
    pub mac: Option<bt::MacAddress>,
    pub name: Option<String>,
    pub prompt_volume: Option<u8>,
    pub scene: Option<bt::SceneMode>,
    pub eq_preset: Option<bt::EqPreset>,
    pub custom_eq: Option<bt::CustomEqSettings>,
    pub shutdown: Option<bt::ShutdownTimer>,
    pub issues: Vec<TelemetryField>,
}

impl BtReadout {
    /// No query answered.
    pub fn is_empty(&self) -> bool {
        self.firmware.is_none()
            && self.battery.is_none()
            && self.mac.is_none()
            && self.name.is_none()
            && self.prompt_volume.is_none()
            && self.scene.is_none()
            && self.eq_preset.is_none()
            && self.custom_eq.is_none()
            && self.shutdown.is_none()
    }
}

/// Runs the queries of one refresh and stops at the first link loss.
struct Reader<'a, T: bt::Transport> {
    client: &'a mut bt::Client<T>,
    issues: Vec<TelemetryField>,
    last_error: Option<bt::TransportError>,
    link_lost: bool,
}

impl<T: bt::Transport> Reader<'_, T> {
    fn read<V>(
        &mut self,
        field: TelemetryField,
        query: impl FnOnce(&mut bt::Client<T>) -> Result<V, bt::TransportError>,
    ) -> Option<V> {
        if self.link_lost {
            return None;
        }
        match query(self.client) {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("Bluetooth {field}: {error}");
                self.issues.push(field);
                self.link_lost = matches!(
                    error,
                    bt::TransportError::Disconnected | bt::TransportError::Io(_)
                );
                self.last_error = Some(error);
                None
            }
        }
    }
}

/// Read every documented field. A lost link, or a refresh in which no query
/// answered, is an error: the control session is dead, not "partially read".
pub fn read_bt_state<T: bt::Transport>(
    client: &mut bt::Client<T>,
) -> Result<BtReadout, bt::TransportError> {
    let mut r = Reader {
        client,
        issues: Vec::new(),
        last_error: None,
        link_lost: false,
    };
    let firmware = r.read(TelemetryField::FirmwareVersion, |c| c.firmware_version());
    let battery = r
        .read(TelemetryField::BatteryLevel, |c| c.battery_level())
        .map(|b| b.percent());
    let mac = r.read(TelemetryField::MacAddress, |c| c.classic_mac());
    let name = r.read(TelemetryField::DeviceName, |c| c.device_name());
    let prompt_volume = r
        .read(TelemetryField::PromptVolume, |c| c.prompt_volume())
        .map(|v| v.level());
    let scene = r.read(TelemetryField::SoundMode, |c| c.scene_mode());
    let eq_preset = r.read(TelemetryField::EqPreset, |c| c.eq_preset());
    let custom_eq = r.read(TelemetryField::CustomEq, |c| c.custom_eq());
    let shutdown = r.read(TelemetryField::AutoOff, |c| c.shutdown_timer());
    let readout = BtReadout {
        firmware,
        battery,
        mac,
        name,
        prompt_volume,
        scene,
        eq_preset,
        custom_eq,
        shutdown,
        issues: r.issues,
    };
    match r.last_error {
        Some(error) if r.link_lost || readout.is_empty() => Err(error),
        _ => Ok(readout),
    }
}

pub fn apply_bt_readout(
    state: &AppState,
    device_id: Option<&str>,
    readout: &BtReadout,
    link: BtLinkKind,
) -> AppState {
    let old = &state.bluetooth;
    let connected = !readout.is_empty();
    let bluetooth = BluetoothSessionState {
        connected,
        link,
        mac: readout
            .mac
            .map_or_else(|| old.mac.clone(), |mac| mac.to_string()),
        firmware: readout
            .firmware
            .map_or_else(|| old.firmware.clone(), version_text),
        battery_percent: readout.battery.or(old.battery_percent),
        device_name: readout.name.clone().or_else(|| old.device_name.clone()),
        scene_mode: readout.scene.map_or(old.scene_mode, bt::SceneMode::byte),
        eq_preset: readout.eq_preset.map_or(old.eq_preset, bt::EqPreset::byte),
        eq_bands: readout
            .custom_eq
            .as_ref()
            .map_or_else(|| old.eq_bands.clone(), eq_bands_from_settings),
        eq_readback: readout
            .custom_eq
            .clone()
            .or_else(|| old.eq_readback.clone()),
        prompt_volume: readout.prompt_volume.unwrap_or(old.prompt_volume),
        shutdown_minutes: readout
            .shutdown
            .map_or(old.shutdown_minutes, bt::ShutdownTimer::as_minutes),
    };
    let firmware = readout.firmware.map(version_text);
    let device_status = if connected {
        DeviceStatus::Connected
    } else {
        DeviceStatus::NoResponse
    };
    AppState {
        bluetooth,
        // A successful read proves a live link, e.g. after a reconnect that
        // no scan has seen yet.
        ..state.map_device_target(device_id, DeviceKind::Bluetooth, |device| ConnectedDevice {
            online: device.online || connected,
            ..device
                .with_telemetry(readout.battery, firmware.clone())
                .with_status(device_status)
        })
    }
    .with_status(refresh_status(
        DeviceKind::Bluetooth,
        readout.issues.clone(),
        ActionSuccess::BluetoothRefreshed,
    ))
}

/// Outcome of a verified Bluetooth write: `done` when the readback shows the
/// request, otherwise a warning naming the operation.
pub(super) fn readback_status<T: PartialEq + std::fmt::Debug>(
    action: Action,
    done: ActionSuccess,
    readback: &bt::Readback<T>,
) -> StatusMessage {
    if readback.confirmed() {
        StatusMessage::Succeeded(done)
    } else {
        StatusMessage::Warning(ActionWarning::NotApplied(action))
    }
}
