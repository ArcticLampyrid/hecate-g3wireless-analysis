//! USB, UBOOT and Bluetooth discovery and its folding into [`AppState`].

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use crate::bluetooth as bt;
use crate::hid;
use crate::jieli::scsi::{self, ScsiDevice};
use crate::message::{DiscoveryError, StatusMessage, UiError};
use crate::state::{
    AppState, BtLinkKind, ConnectedDevice, DeviceKind, DeviceLocator, DeviceStatus,
    HeadsetSessionState, DongleSessionState, PLACEHOLDER,
};

/// Group HID collections into one entry per physical device and add UBOOT
/// storage targets.
pub fn usb_devices_from_discovery(
    hid_devices: &[hid::DiscoveredHidDevice],
    uboot: &[ScsiDevice],
) -> Vec<ConnectedDevice> {
    let mut groups: Vec<(hid::DeviceRole, Option<String>, bool)> = Vec::new();
    for device in hid_devices {
        match groups
            .iter_mut()
            .find(|(role, serial, _)| *role == device.role && *serial == device.serial)
        {
            Some(group) => group.2 |= device.descriptor_verified,
            None => groups.push((
                device.role,
                device.serial.clone(),
                device.descriptor_verified,
            )),
        }
    }
    groups
        .into_iter()
        .map(|(role, serial, ok)| match role {
            hid::DeviceRole::Headset => ConnectedDevice::usb_headset(serial.as_deref(), ok),
            hid::DeviceRole::Dongle => ConnectedDevice::usb_dongle(serial.as_deref(), ok),
        })
        .chain(
            uboot
                .iter()
                .map(|device| ConnectedDevice::uboot(device.path.clone(), &device.product)),
        )
        .collect()
}

/// A peer is the headset when its name says so, when the host has evidence of
/// the EDIFIER vendor service (BlueZ cached `UUIDs` naming `edf00000-…` or the
/// BLE service, or an SDP record), or when its address is already known; a
/// renamed headset therefore stays listed.
pub fn is_hecate_peer(peer: &bt::Peer, known: &[bt::MacAddress]) -> bool {
    let named = peer.name.as_deref().is_some_and(|name| {
        let lower = name.to_lowercase();
        lower.contains("hecate") || lower.contains("g3") || name == bt::BLE_ADVERTISED_NAME
    });
    named || peer.has_vendor_service() || known.contains(&peer.address)
}

/// Paired classic peers and BLE advertisers that look like the headset.
pub fn bluetooth_devices_from_peers(
    classic: &[bt::Peer],
    ble: &[bt::Peer],
    known: &[bt::MacAddress],
) -> Vec<ConnectedDevice> {
    let classic_entries = classic
        .iter()
        .filter(|peer| peer.paired && is_hecate_peer(peer, known))
        .map(|peer| {
            ConnectedDevice::bluetooth(
                &peer.address.to_string(),
                peer.name.as_deref(),
                BtLinkKind::Rfcomm,
                peer.connected,
            )
        });
    let ble_entries = ble
        .iter()
        .filter(|peer| is_hecate_peer(peer, known))
        .map(|peer| {
            ConnectedDevice::bluetooth(
                &peer.address.to_string(),
                peer.name.as_deref(),
                BtLinkKind::Ble,
                true,
            )
            .with_status(DeviceStatus::Connectable)
        });
    classic_entries.chain(ble_entries).collect()
}

/// Bluetooth addresses the state already attributes to the headset.
pub fn known_bt_addresses(state: &AppState) -> Vec<bt::MacAddress> {
    state
        .devices
        .iter()
        .filter_map(|device| match &device.locator {
            DeviceLocator::Bluetooth { address, .. } => Some(address.as_str()),
            _ => None,
        })
        .chain([state.bluetooth.mac.as_str()])
        .filter_map(|text| bt::MacAddress::parse(text).ok())
        .collect()
}

/// Result of one blocking discovery pass.
#[derive(Debug, Clone, Default)]
pub struct DiscoverySnapshot {
    pub devices: Vec<ConnectedDevice>,
    pub errors: Vec<DiscoveryError>,
}

pub fn discover_usb() -> DiscoverySnapshot {
    let mut errors = Vec::new();
    let hid_devices = hid::discover_hid_devices().unwrap_or_else(|error| {
        eprintln!("HID discovery: {error}");
        errors.push(DiscoveryError::Usb);
        Vec::new()
    });
    let uboot = scsi::enumerate_devices().unwrap_or_else(|error| {
        eprintln!("UBOOT discovery: {error}");
        errors.push(DiscoveryError::Uboot);
        Vec::new()
    });
    DiscoverySnapshot {
        devices: usb_devices_from_discovery(&hid_devices, &uboot),
        errors,
    }
}

pub fn discover_bluetooth(
    ble_scan: Option<Duration>,
    known: &[bt::MacAddress],
) -> DiscoverySnapshot {
    let mut errors = Vec::new();
    let classic = bt::discover().unwrap_or_else(|error| {
        eprintln!("Bluetooth discovery: {error}");
        errors.push(DiscoveryError::Bluetooth);
        Vec::new()
    });
    let ble = match ble_scan {
        Some(scan) if cfg!(target_os = "linux") => bt::discover_ble_advertisers(scan)
            .unwrap_or_else(|error| {
                eprintln!("BLE scan: {error}");
                errors.push(DiscoveryError::Ble);
                Vec::new()
            }),
        _ => Vec::new(),
    };
    DiscoverySnapshot {
        devices: bluetooth_devices_from_peers(&classic, &ble, known),
        errors,
    }
}

/// USB, UBOOT and Bluetooth discovery in one pass (CLI and tests).
pub fn discover_all(ble_scan: Option<Duration>) -> DiscoverySnapshot {
    let usb = discover_usb();
    let bluetooth = discover_bluetooth(ble_scan, &[]);
    let state = AppState::default().with_devices_of(
        &DeviceKind::ALL,
        usb.devices.into_iter().chain(bluetooth.devices).collect(),
    );
    DiscoverySnapshot {
        devices: state.devices,
        errors: usb.errors.into_iter().chain(bluetooth.errors).collect(),
    }
}

pub(super) const USB_KINDS: [DeviceKind; 3] = [
    DeviceKind::UsbHeadset,
    DeviceKind::UsbDongle,
    DeviceKind::Uboot,
];

pub fn apply_usb_discovery(state: &AppState, devices: Vec<ConnectedDevice>) -> AppState {
    let next = state.with_devices_of(&USB_KINDS, devices);
    let headset = next.target_of(DeviceKind::UsbHeadset).cloned();
    let dongle = next.target_of(DeviceKind::UsbDongle).cloned();
    AppState {
        headset: match &headset {
            Some(device) => HeadsetSessionState {
                serial: usb_serial(device),
                vendor_descriptor_ok: device.descriptor_ok,
                ..next.headset.clone()
            },
            None => HeadsetSessionState::default(),
        },
        dongle: match &dongle {
            Some(device) => DongleSessionState {
                serial: usb_serial(device),
                vendor_descriptor_ok: device.descriptor_ok,
                ..next.dongle.clone()
            },
            None => DongleSessionState::default(),
        },
        ..next.clone()
    }
}

/// Serial number a USB workspace shows.
fn usb_serial(device: &ConnectedDevice) -> String {
    device
        .identity
        .clone()
        .unwrap_or_else(|| PLACEHOLDER.to_owned())
}

/// The scan summary: entries per kind and the sources that failed.
pub(super) fn discovery_status(state: &AppState, errors: &[DiscoveryError]) -> AppState {
    let found = DeviceKind::ALL
        .iter()
        .filter_map(|&kind| {
            let count = state.devices.iter().filter(|d| d.kind == kind).count();
            (count > 0).then_some((kind, count))
        })
        .collect();
    state.with_status(StatusMessage::DiscoveryComplete {
        found,
        errors: errors.to_vec(),
    })
}

/// Selection pinned to the selected USB entry of each role, else the first.
pub fn hid_selection(state: &AppState) -> hid::DeviceSelection {
    let serial = |kind: DeviceKind| match &state.target_of(kind)?.locator {
        DeviceLocator::Hid { serial } => serial.clone(),
        _ => None,
    };
    hid::DeviceSelection {
        headset_serial: serial(DeviceKind::UsbHeadset),
        dongle_serial: serial(DeviceKind::UsbDongle),
    }
}

/// Does the selected entry need an automatic telemetry read after a scan?
/// Yes when it is online and the scan changed the selection or the entry was
/// never read.
pub(super) fn needs_auto_refresh(
    state: &AppState,
    previous_selection: Option<&str>,
) -> Option<DeviceKind> {
    let device = state.selected().filter(|device| device.online)?;
    let changed = previous_selection != Some(device.id.as_str());
    (changed || device.firmware_version.is_none()).then_some(device.kind)
}

// ---------------------------------------------------------------------------
// UBOOT handoff continuity
// ---------------------------------------------------------------------------

/// UBOOT targets present before a `03` handoff.
pub(super) fn uboot_inventory() -> Result<BTreeSet<PathBuf>, UiError> {
    scsi::enumerate_devices()
        .map(|devices| devices.into_iter().map(|device| device.path).collect())
        .map_err(|error| {
            eprintln!("UBOOT inventory: {error}");
            UiError::UbootInventory
        })
}

/// The device the handoff produced: the only UBOOT target that was not in
/// `before`. Pre-existing targets are never chosen.
pub fn new_uboot_device(
    before: &BTreeSet<PathBuf>,
    now: &[ScsiDevice],
) -> Result<Option<PathBuf>, UiError> {
    let fresh: Vec<&ScsiDevice> = now
        .iter()
        .filter(|device| !before.contains(&device.path))
        .collect();
    match fresh.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some(only.path.clone())),
        many => Err(UiError::UbootAmbiguous(many.len())),
    }
}

pub(super) fn wait_for_uboot(
    before: &BTreeSet<PathBuf>,
    timeout: Duration,
) -> Result<PathBuf, UiError> {
    let deadline = Instant::now() + timeout;
    loop {
        let devices = scsi::enumerate_devices().unwrap_or_default();
        if let Some(path) = new_uboot_device(before, &devices)? {
            return Ok(path);
        }
        if Instant::now() >= deadline {
            return Err(UiError::UbootTimeout);
        }
        thread::sleep(Duration::from_millis(1000));
    }
}
