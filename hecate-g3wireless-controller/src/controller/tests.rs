use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::backends::{bt_target, BtTarget, Worker};
use super::*;
use crate::i18n::{Locale, Localize};
use crate::jieli::plan::{FlashPhase, FlashProgress};
use crate::jieli::scsi::ScsiDevice;
use crate::jieli::ufw::{self, PreparationOptions, PreparedPackage};
use crate::linux_quirk::{HecateUsbDevice, UsbScan, VendorDescriptorState};
use crate::message::*;
use crate::state::*;
use crate::UiDeviceKind;

fn english() -> &'static i18n_embed::fluent::FluentLanguageLoader {
    crate::i18n::loader(Locale::EnUs)
}

fn hid_device(
    role: hid::DeviceRole,
    serial: &str,
    path: &str,
    verified: bool,
) -> hid::DiscoveredHidDevice {
    hid::DiscoveredHidDevice {
        role,
        product_id: role.product_id(),
        path: CString::new(path).unwrap(),
        serial: Some(serial.to_owned()),
        manufacturer: None,
        product: None,
        interface_number: 3,
        usage_page: hid::VENDOR_USAGE_PAGE,
        usage: hid::VENDOR_USAGE,
        descriptor_len: Some(39),
        has_vendor_usage: verified,
        report_sizes: Vec::new(),
        descriptor_verified: verified,
        open_error: None,
    }
}

fn peer(address: &str, name: &str, paired: bool, connected: bool) -> bt::Peer {
    bt::Peer {
        address: bt::MacAddress::parse(address).unwrap(),
        name: Some(name.to_owned()),
        paired,
        connected,
        vendor_channel: Some(10),
        ..bt::Peer::default()
    }
}

trait PeerExt {
    fn without_vendor_service(self) -> Self;
}

impl PeerExt for bt::Peer {
    fn without_vendor_service(self) -> Self {
        Self {
            vendor_channel: None,
            ..self
        }
    }
}

fn sample_state() -> AppState {
    let usb = usb_devices_from_discovery(
        &[
            hid_device(
                hid::DeviceRole::Dongle,
                "2021081720",
                "/dev/hidraw4",
                true,
            ),
            hid_device(
                hid::DeviceRole::Dongle,
                "2021081720",
                "/dev/hidraw5",
                false,
            ),
            hid_device(hid::DeviceRole::Headset, "2021081721", "/dev/hidraw6", true),
        ],
        &[ScsiDevice {
            path: PathBuf::from("/dev/sg2"),
            vendor: "BR28".into(),
            product: "UBOOT1.00".into(),
            revision: "1.00".into(),
            usb_vid: Some(0x4C4A),
            usb_pid: Some(0x3442),
        }],
    );
    let bluetooth = bluetooth_devices_from_peers(
        &[
            peer("C8:24:78:8D:23:D7", "HECATE G3 Wireless", true, true),
            peer("11:22:33:44:55:66", "Some Speaker", true, true).without_vendor_service(),
        ],
        &[],
        &[],
    );
    apply_usb_discovery(&AppState::default(), usb)
        .with_devices_of(&[DeviceKind::Bluetooth], bluetooth)
}

#[test]
fn multi_device_enumeration_lists_every_personality() {
    let state = sample_state();
    let items = state.sidebar_items(english());
    let tags: Vec<_> = items.iter().map(|i| i.transport_tag.to_string()).collect();
    assert_eq!(
        tags,
        [
            "USB Headset",
            "2.4G Dongle",
            "Bluetooth Headset",
            "Firmware Update Mode"
        ]
    );
    assert_eq!(
        items[1].identity_text, "Serial: 2021081720",
        "two dongle collections are one entry"
    );
    assert_eq!(items[2].identity_text, "MAC: C8:24:78:8D:23:D7");
    assert_eq!(items[2].title, "HECATE G3 Wireless — Bluetooth Headset");
    assert_eq!(state.headset.serial, "2021081721");
    assert!(state.dongle.vendor_descriptor_ok);
    let selection = hid_selection(&state);
    assert_eq!(selection.headset_serial.as_deref(), Some("2021081721"));
    assert_eq!(selection.dongle_serial.as_deref(), Some("2021081720"));
    assert_eq!(
        bt_target(&state),
        Some(BtTarget {
            device_id: "bt:C8:24:78:8D:23:D7".into(),
            address: "C8:24:78:8D:23:D7".into(),
            link: BtLinkKind::Rfcomm
        })
    );
    assert_eq!(
        state.uboot_target().and_then(uboot_path),
        Some(Path::new("/dev/sg2"))
    );
    // A USB rescan that loses the headset drops its session.
    let rescanned = apply_usb_discovery(&state, Vec::new());
    assert_eq!(rescanned.headset, HeadsetSessionState::default());
}

#[test]
fn ble_advertisers_and_unconnected_peers_are_listed() {
    let devices = bluetooth_devices_from_peers(
        &[peer("C8:24:78:8D:23:D7", "HECATE G3 Wireless", true, false)],
        &[peer(
            "D0:00:00:00:00:01",
            bt::BLE_ADVERTISED_NAME,
            false,
            false,
        )],
        &[],
    );
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0].status, DeviceStatus::PairedDisconnected);
    assert_eq!(devices[0].tone(), Tone::Warning);
    assert_eq!(devices[1].sub_tag, "BLE");
    assert_eq!(devices[1].status, DeviceStatus::Connectable);
}

#[test]
fn confirm_registry_round_trips_and_covers_ui_ids() {
    for action in ConfirmAction::ALL {
        assert_eq!(ConfirmAction::parse(action.id()), Some(action));
    }
    let ids: std::collections::BTreeSet<_> = ConfirmAction::ALL.iter().map(|a| a.id()).collect();
    assert_eq!(ids.len(), ConfirmAction::ALL.len());
    // IDs emitted by the .slint views must resolve.
    let ui_sources = [
        include_str!("../../ui/usb_headset_view.slint"),
        include_str!("../../ui/usb_dongle_view.slint"),
        include_str!("../../ui/bluetooth_view.slint"),
        include_str!("../../ui/firmware_view.slint"),
    ];
    let mut emitted = 0;
    for source in ui_sources {
        let calls = source
            .split("ShellBridge.request-confirm-action(")
            .skip(1)
            .filter(|chunk| chunk.trim_start().starts_with('"'));
        for chunk in calls {
            let id = chunk.split('"').nth(1).expect("quoted id");
            assert!(
                ConfirmAction::parse(id).is_some(),
                "unregistered confirm id {id}"
            );
            emitted += 1;
        }
    }
    assert!(
        emitted >= 10,
        "only {emitted} confirm ids found in the views"
    );
}

#[test]
fn preconditions_follow_attached_devices() {
    let state = sample_state();
    assert!(ConfirmAction::CoordinatedPairing
        .precondition(&state)
        .is_ok());
    let dongle_only = apply_usb_discovery(
        &AppState::default(),
        vec![ConnectedDevice::usb_dongle(Some("1"), true)],
    );
    assert!(ConfirmAction::DongleEnterUboot
        .precondition(&dongle_only)
        .is_ok());
    assert_eq!(
        ConfirmAction::HeadsetEnterUboot.precondition(&dongle_only),
        Err(PreconditionError::DeviceMissing(DeviceKind::UsbHeadset))
    );
    assert_eq!(
        ConfirmAction::BtCoordinatedBinding.precondition(&dongle_only),
        Err(PreconditionError::DeviceMissing(DeviceKind::Bluetooth))
    );
    assert_eq!(
        ConfirmAction::DongleRemoteClearBt.precondition(&dongle_only),
        Err(PreconditionError::HeadsetNotLinked)
    );
}

/// A CRC-valid FC86 record whose first product header carries `alignment_hi`
/// (`0x10` selects the 4096-byte image group, `0x01` the 256-byte group).
fn product_record(alignment_hi: u8) -> Vec<u8> {
    use crate::jieli::codec::{crc16, xor_stream};
    let mut header = [0u8; 32];
    header[13] = alignment_hi;
    let crc = crc16(&header[2..]);
    header[..2].copy_from_slice(&crc.to_le_bytes());
    let mut record = vec![0u8; 512];
    record[4..36].copy_from_slice(&xor_stream(&header, 0xffff));
    let crc = crc16(&record[2..0xc4]);
    record[..2].copy_from_slice(&crc.to_le_bytes());
    record
}

#[test]
fn firmware_preparation_writes_hecate_dll22_footer() {
    let family = crate::jieli::loaders::lookup("br28").unwrap();
    for (target, alignment_hi, entry, size) in [
        (FirmwareTarget::Headset, 0x10, "flash.bin", 778_240),
        (FirmwareTarget::Dongle, 0x01, "flash2.bin", 472_832),
    ] {
        let record = product_record(alignment_hi);
        let select =
            |package: &PreparedPackage| package.select_image(&record, family, 0xef4016).unwrap();
        let (image, selection) = select(&prepare_firmware(bundled_firmware(target)).unwrap());
        assert_eq!((selection.entry.as_str(), image.len()), (entry, size));
        let footer = image.len() - 16;
        assert_eq!(&image[footer..footer + 7], b"dll\x0022\x00", "{target:?}");
        // The generic flasher default leaves the reserved bytes as packaged.
        let generic =
            ufw::prepare_ufw(bundled_firmware(target), PreparationOptions::default()).unwrap();
        let (plain, _) = select(&generic);
        assert_eq!(&plain[footer..footer + 7], &[0xff; 7]);
        assert_eq!(plain[..footer], image[..footer]);
        assert_eq!(plain[footer + 7..], image[footer + 7..]);
    }
}

#[test]
fn firmware_sources_inspect_offline() {
    for (target, file) in [
        (FirmwareTarget::Headset, "upgrade_device.ufw"),
        (FirmwareTarget::Dongle, "upgrade_dongle.ufw"),
    ] {
        let source = FirmwareSource::Bundled(target);
        let path = default_ufw_path(target).expect("bundled file in source tree");
        assert!(path.ends_with(file));
        assert_eq!(std::fs::read(&path).unwrap(), bundled_firmware(target));
        let ufw = inspect_firmware(&source);
        assert!(ufw.is_valid(), "{ufw:?}");
        assert_eq!(ufw.verdict(), UfwVerdict::Passed);
        let metadata = ufw.metadata().unwrap();
        assert!(
            metadata
                .loaders
                .iter()
                .any(|loader| loader.family == "br28"),
            "{metadata:?}"
        );
        assert!(metadata.compatible_families.iter().any(|f| f == "br28"));
        assert!(crate::i18n::ufw_loaders_text(english(), metadata).contains("br28.bin bundled"));
    }
    let missing = inspect_firmware(&FirmwareSource::Custom(PathBuf::from("/nonexistent/x.ufw")));
    assert!(!missing.is_valid());
    assert!(
        matches!(&missing, UfwState::Failed { kind: UfwFailKind::Unreadable, error } if error.contains("/nonexistent/x.ufw")),
        "{missing:?}"
    );
    assert_eq!(
        missing.verdict().localize(english()),
        "Cannot read this file",
        "user verdict hides the OS error"
    );
    // An unset custom path is rejected offline, never resolved to bundled.
    let unset = FirmwareSource::resolve(FirmwareTarget::Headset, false, "");
    let ufw = inspect_firmware(&unset);
    assert!(!ufw.is_valid());
    assert_eq!(ufw, UfwState::Unset);
    assert!(inspect_firmware_details(&unset).is_err());
}

#[test]
fn flash_progress_is_monotonic_across_phases() {
    let phases = [
        FlashPhase::Discover,
        FlashPhase::RamUpload,
        FlashPhase::RamReadback,
        FlashPhase::RamExecute,
        FlashPhase::Handshake,
        FlashPhase::ProductCheck,
        FlashPhase::Plan,
        FlashPhase::Program,
        FlashPhase::Reset,
        FlashPhase::Complete,
    ];
    let mut last = 0;
    for phase in phases {
        for completed in [0, 5, 10] {
            let percent = flash_progress_percent(&FlashProgress {
                phase,
                completed,
                total: 10,
                address: None,
            });
            assert!(percent >= last, "{phase:?} {completed}");
            last = percent;
        }
    }
    assert_eq!(last, 100);
}

#[test]
fn telemetry_maps_into_sessions() {
    let info_frame = hid::Frame::new(
        hid::Channel::Dongle,
        0x00,
        vec![1, 80, 2, 1, 1, 4, 1, 0, 8],
    )
    .unwrap();
    let info = hid::decode_combined_info(&info_frame).unwrap();
    let telemetry = hid::DongleTelemetry {
        link: hid::LinkState::Linked,
        info: Some(info.clone()),
        mac: Some(hid::MacAddress::new([0xC8, 0x24, 0x78, 0x8D, 0x23, 0xD7])),
        firmware: None,
        issues: Vec::new(),
    };
    let state = apply_dongle_telemetry(&sample_state(), None, &telemetry);
    assert!(state.dongle.rf_linked);
    assert_eq!(state.dongle.paired_mac, "C8:24:78:8D:23:D7");
    assert_eq!(state.dongle.linked_headset_battery, Some(80));
    assert_eq!(state.dongle.linked_headset_firmware, "v1.1.4");
    let entry = state.first_of(DeviceKind::UsbDongle).unwrap();
    assert_eq!(entry.status, DeviceStatus::HeadsetConnected);
    assert_eq!(entry.battery_percent, Some(80));
    assert_eq!(
        state.status.message,
        StatusMessage::Succeeded(ActionSuccess::DongleRefreshed {
            headset_linked: true
        })
    );

    let headset = apply_headset_telemetry(
        &state,
        None,
        &hid::HeadsetTelemetry {
            info: Some(hid::CombinedInfo {
                channel: hid::Channel::Headset,
                ..info
            }),
            mac: None,
            issues: Vec::new(),
        },
    );
    assert_eq!(headset.headset.battery_percent, Some(80));
    assert_eq!(headset.headset.firmware, "v1.1.4");

    // A refresh that misses fields reports them as typed fields.
    let partial = apply_headset_telemetry(
        &state,
        None,
        &hid::HeadsetTelemetry {
            info: None,
            mac: None,
            issues: vec![hid::TelemetryIssue {
                field: TelemetryField::MacAddress,
                message: "timeout".into(),
            }],
        },
    );
    assert_eq!(
        partial.status.message,
        StatusMessage::Warning(ActionWarning::PartialRefresh {
            device: DeviceKind::UsbHeadset,
            fields: vec![TelemetryField::MacAddress],
        })
    );
    assert_eq!(partial.status.tone(), Tone::Warning);
    assert_eq!(
        partial.status.message.localize(english()),
        "Headset status partially refreshed: MAC address could not be read"
    );
    assert_eq!(
        partial.first_of(DeviceKind::UsbHeadset).unwrap().status,
        DeviceStatus::NoResponse
    );
}

#[test]
fn bluetooth_readout_updates_state() {
    let mut client = bt::Client::new(bt::MockTransport::new())
        .with_timeout(Duration::from_millis(1))
        .with_optional_timeout(Duration::from_millis(1));
    // A link on which no query answers is a dead session, not a partial read.
    assert!(
        read_bt_state(&mut client).is_err(),
        "empty mock answers nothing"
    );
    let custom = bt::CustomEqSettings::baseline()
        .with_band_gain(bt::CustomEqBand::Hz500, bt::EqGain::from_db(3).unwrap());
    let readout = BtReadout {
        battery: Some(55),
        scene: Some(bt::SceneMode::Fps),
        custom_eq: Some(custom),
        ..BtReadout::default()
    };
    let state = apply_bt_readout(&sample_state(), None, &readout, BtLinkKind::Ble);
    assert!(state.bluetooth.connected);
    assert_eq!(state.bluetooth.scene_mode, 1);
    assert_eq!(state.bluetooth.eq_bands[1].gain_db, 3);
    assert_eq!(state.bluetooth.link, BtLinkKind::Ble);
    assert_eq!(
        state
            .first_of(DeviceKind::Bluetooth)
            .unwrap()
            .battery_percent,
        Some(55)
    );
}

#[test]
fn store_projects_into_window_and_wires_callbacks() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let store = Arc::new(Store::new(ui.as_weak(), sample_state()));
    store.update(|s| s.with_selected("bt:C8:24:78:8D:23:D7"));
    store.render(&ui);
    assert_eq!(ui.global::<ShellBridge>().get_selected_device_index(), 2);
    assert_eq!(
        ui.global::<ShellBridge>().get_active_device_kind(),
        UiDeviceKind::Bluetooth
    );

    // Confirmation routing through the window callbacks.
    let controller = Controller::new(&ui, Arc::clone(&store));
    wire(&ui, &controller);
    ui.global::<HeadsetBridge>()
        .invoke_switch_connection_mode(1);
    assert!(ui.global::<ShellBridge>().get_confirm_dialog_open());
    assert_eq!(
        ui.global::<ShellBridge>().get_confirm_action_id(),
        "headset-switch-bt"
    );
    assert_eq!(
        store.snapshot().confirm,
        Some(ConfirmAction::HeadsetSwitchMode(
            hid::ConnectionMode::Bluetooth
        ))
    );
    assert_eq!(
        ui.global::<ShellBridge>().get_confirm_title(),
        "Switch the headset to Bluetooth mode?"
    );
    assert!(ui
        .global::<ShellBridge>()
        .get_confirm_description()
        .contains("leaves its current USB connection"));
    // The open dialog follows a language switch.
    ui.global::<ShellBridge>().invoke_select_language(2);
    store.render(&ui);
    let chinese = crate::i18n::confirm_prompt(
        crate::i18n::loader(Locale::ZhCn),
        ConfirmAction::HeadsetSwitchMode(hid::ConnectionMode::Bluetooth),
        &store.snapshot(),
    );
    assert_eq!(
        ui.global::<ShellBridge>().get_confirm_title(),
        chinese.title
    );
    ui.global::<ShellBridge>().invoke_select_language(1);
    store.render(&ui);
    ui.global::<ShellBridge>()
        .invoke_request_confirm_action("bogus".into());
    assert!(!ui.global::<ShellBridge>().get_confirm_dialog_open());
    assert_eq!(
        store.snapshot().status.message,
        StatusMessage::InvalidInput(InputError::UnknownConfirmAction("bogus".into()))
    );
    ui.global::<BluetoothBridge>()
        .invoke_update_eq_band(0, 4, 7);
    store.render(&ui);
    let band =
        slint::Model::row_data(&ui.global::<BluetoothBridge>().get_custom_eq_bands(), 0).unwrap();
    assert_eq!((band.gain_db, band.q_factor), (4, 7));
    ui.global::<ShellBridge>().invoke_confirm_action_cancelled();
    assert_eq!(
        store.snapshot().status.message,
        StatusMessage::OperationCancelled
    );
    assert_eq!(store.snapshot().confirm, None);
    store.render(&ui);
    assert_eq!(
        ui.global::<ShellBridge>().get_status_message(),
        "Operation cancelled"
    );
}

#[test]
fn renamed_headsets_stay_listed() {
    let renamed = peer("C8:24:78:8D:23:D7", "My Cans", true, true);
    // The EDIFIER vendor SPP record identifies it without the name.
    assert!(is_hecate_peer(&renamed, &[]));
    // BlueZ's cached UUIDs identify it without sdptool.
    let uuid_only = bt::Peer {
        vendor_uuid: true,
        ..renamed.clone().without_vendor_service()
    };
    assert!(is_hecate_peer(&uuid_only, &[]));
    let unresolved = renamed.clone().without_vendor_service();
    assert!(!is_hecate_peer(&unresolved, &[]));
    // A known address keeps it when SDP is unavailable.
    let known = known_bt_addresses(&sample_state());
    assert!(is_hecate_peer(&unresolved, &known));
    assert_eq!(
        bluetooth_devices_from_peers(&[unresolved], &[], &known).len(),
        1
    );
}

#[test]
fn uboot_handoff_ignores_preexisting_targets() {
    let device = |path: &str| ScsiDevice {
        path: PathBuf::from(path),
        vendor: "BR28".into(),
        product: "UBOOT1.00".into(),
        revision: "1.00".into(),
        usb_vid: Some(0x4C4A),
        usb_pid: Some(0x3442),
    };
    let before = [PathBuf::from("/dev/sg2")].into_iter().collect();
    assert_eq!(new_uboot_device(&before, &[device("/dev/sg2")]), Ok(None));
    assert_eq!(
        new_uboot_device(&before, &[device("/dev/sg2"), device("/dev/sg3")]),
        Ok(Some(PathBuf::from("/dev/sg3")))
    );
    assert_eq!(
        new_uboot_device(&before, &[device("/dev/sg3"), device("/dev/sg4")]),
        Err(UiError::UbootAmbiguous(2))
    );
}

#[test]
fn telemetry_attributes_to_the_queried_dongle() {
    let state = apply_usb_discovery(
        &AppState::default(),
        vec![
            ConnectedDevice::usb_dongle(Some("R1"), true),
            ConnectedDevice::usb_dongle(Some("R2"), true),
        ],
    )
    .with_selected("usb-dongle:R2");
    let telemetry = hid::DongleTelemetry {
        link: hid::LinkState::Unlinked,
        info: None,
        mac: None,
        firmware: None,
        issues: Vec::new(),
    };
    let next = apply_dongle_telemetry(&state, Some("usb-dongle:R2"), &telemetry);
    let status = |id: &str| next.devices.iter().find(|d| d.id == id).unwrap().status;
    assert_eq!(status("usb-dongle:R2"), DeviceStatus::HeadsetDisconnected);
    assert_eq!(status("usb-dongle:R1"), DeviceStatus::Connected);
    // An unlinked dongle refreshes cleanly: no headset MAC, no warning.
    assert_eq!(next.status.tone(), Tone::Success);
    assert!(!next.dongle.rf_linked);
    assert_eq!(next.dongle.paired_mac, PLACEHOLDER);
}

#[test]
fn empty_bluetooth_readout_is_not_connected() {
    let state = apply_bt_readout(
        &sample_state(),
        Some("bt:C8:24:78:8D:23:D7"),
        &BtReadout::default(),
        BtLinkKind::Rfcomm,
    );
    assert!(!state.bluetooth.connected);
    assert_eq!(
        state.first_of(DeviceKind::Bluetooth).unwrap().status,
        DeviceStatus::NoResponse
    );
}

#[test]
fn quirk_scan_maps_flags_and_keeps_last_result() {
    let scan = UsbScan {
        platform_supported: true,
        quirks_parameter: Some("35bb:a220:r".into()),
        ..UsbScan::default()
    };
    let previous = LinuxQuirkSessionState {
        last_result: Some(QuirkNotice::Failed {
            action: Action::ApplyQuirk,
            error: UiError::QuirkCommandFailed,
        }),
        ..LinuxQuirkSessionState::default()
    };
    let ports_line =
        |state: &LinuxQuirkSessionState| crate::i18n::quirk_ports_line(english(), state);
    assert_eq!(
        ports_line(&previous),
        "Connected devices: waiting for detection…"
    );
    let partial = quirk_state_from_scan(&previous, &scan, &[]);
    assert!(partial.dongle_quirk && !partial.headset_quirk);
    assert!(!partial.healthy());
    assert!(partial.ports.is_empty() && partial.uboot_paths.is_empty());
    assert_eq!(
        ports_line(&partial),
        "Connected devices: no headset or dongle detected"
    );
    // Both quirks set with no 35bb:* device attached (for example only a
    // UBOOT target): nothing contradicts the quirk, so the panel is healthy.
    let complete_scan = UsbScan {
        quirks_parameter: Some("35bb:a220:r,35bb:a21f:r".into()),
        ..scan
    };
    let complete = quirk_state_from_scan(&previous, &complete_scan, &[PathBuf::from("/dev/sg3")]);
    assert!(complete.headset_quirk && complete.dongle_quirk);
    assert!(complete.descriptors_ok);
    assert!(complete.healthy());
    assert_eq!(complete.uboot_paths, [PathBuf::from("/dev/sg3")]);
    assert_eq!(
        ports_line(&complete),
        "Connected devices: Jieli UBOOT (/dev/sg3)"
    );
    // A dongle still enumerated without its vendor descriptor is a fault.
    let restricted = quirk_state_from_scan(
        &previous,
        &UsbScan {
            devices: vec![HecateUsbDevice {
                role: hid::DeviceRole::Dongle,
                vendor_id: hid::VENDOR_ID,
                product_id: hid::DONGLE_PRODUCT_ID,
                sysfs_name: "3-1".into(),
                busnum: Some(3),
                devnum: Some(4),
                product: None,
                serial: None,
                port: None,
                port_disable: None,
                authorized: None,
                vendor_descriptor: VendorDescriptorState::Missing,
            }],
            ..complete_scan
        },
        &[],
    );
    assert!(!restricted.descriptors_ok);
    assert!(!restricted.healthy());
    assert_eq!(
        restricted.ports,
        [QuirkPortItem {
            role: hid::DeviceRole::Dongle,
            sysfs_name: "3-1".into(),
            restricted: true,
        }]
    );
    assert_eq!(
        ports_line(&restricted),
        "Connected devices: Dongle (port 3-1, restricted mode)"
    );
    // A rescan keeps the last action's result and its severity together.
    assert_eq!(complete.last_result, previous.last_result);
    assert_eq!(complete.last_result_tone(), Tone::Danger);
}

#[test]
fn flash_requires_a_pinned_approval_and_a_free_slot() {
    let dongle_only = apply_usb_discovery(
        &AppState::default(),
        vec![ConnectedDevice::usb_dongle(Some("1"), true)],
    );
    let source = FirmwareSource::Bundled(FirmwareTarget::Dongle);
    let (ufw, inspected) = inspect_and_pin(&source);
    let ready = AppState {
        firmware: FirmwareSessionState {
            target: FirmwareTarget::Dongle,
            ufw,
            inspected,
            ..FirmwareSessionState::default()
        },
        ..dongle_only.clone()
    };
    assert!(ConfirmAction::StartUfwFlash.precondition(&ready).is_ok());
    // The confirmation describes the pinned image and the handoff route.
    let prompt = crate::i18n::confirm_prompt(english(), ConfirmAction::StartUfwFlash, &ready);
    assert!(
        prompt
            .description
            .starts_with("Firmware: Bundled dongle firmware\nSize: "),
        "{}",
        prompt.description
    );
    assert!(prompt
        .description
        .contains("The 2.4G Dongle enters update mode first"));
    // A valid summary without pinned bytes is not an approval.
    let unpinned = AppState {
        firmware: FirmwareSessionState {
            inspected: None,
            ..ready.firmware.clone()
        },
        ..ready.clone()
    };
    assert_eq!(
        ConfirmAction::StartUfwFlash.precondition(&unpinned),
        Err(PreconditionError::FirmwareNotApproved)
    );
    // Any running exclusive operation blocks every confirmation.
    let busy = ready.try_begin_exclusive(ExclusiveOp::QuirkReset).unwrap();
    assert_eq!(
        ConfirmAction::StartUfwFlash.precondition(&busy),
        Err(PreconditionError::Busy(ExclusiveOp::QuirkReset))
    );
    assert!(ConfirmAction::DonglePairing.precondition(&busy).is_err());
}

#[test]
fn resync_during_render_is_not_lost() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let store = Arc::new(Store::new(ui.as_weak(), sample_state()));
    store.render(&ui);
    // An optimistic widget edit, then a rejected setter that leaves the state
    // unchanged: the forced section restores the widget.
    ui.global::<BluetoothBridge>().set_prompt_volume(3);
    store.resync_sections(Sections::BT_SETTINGS);
    store.render(&ui);
    assert_eq!(ui.global::<BluetoothBridge>().get_prompt_volume(), 10);
    // Unrelated sections keep their local edits.
    ui.global::<HeadsetBridge>().set_prompt_volume(7);
    store.resync_sections(Sections::BT_SETTINGS);
    store.render(&ui);
    assert_eq!(ui.global::<HeadsetBridge>().get_prompt_volume(), 7);
}

#[test]
fn worker_drop_joins_after_queued_jobs() {
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = Worker::spawn("test-join", 0u32);
    for _ in 0..3 {
        let tx = tx.clone();
        worker.submit(move |count: &mut u32| {
            std::thread::sleep(Duration::from_millis(5));
            *count += 1;
            tx.send(*count).unwrap();
        });
    }
    drop(worker);
    drop(tx);
    assert_eq!(rx.iter().collect::<Vec<_>>(), [1, 2, 3]);
}

#[test]
fn close_is_refused_during_a_flash() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let store = Arc::new(Store::new(ui.as_weak(), sample_state()));
    protect_close(&ui, &store);
    store.update(|s| s.try_begin_exclusive(ExclusiveOp::Flash).unwrap());
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::CloseRequested);
    assert_eq!(
        store.snapshot().status.message,
        StatusMessage::CloseBlocked(ExclusiveOp::Flash)
    );
    assert_eq!(store.snapshot().status.tone(), Tone::Danger);
}

#[test]
fn scans_auto_read_only_new_or_unread_online_selections() {
    let state = sample_state();
    let headset = state.selected().unwrap().id.clone();
    // Initial scan: nothing was selected before.
    assert_eq!(
        discovery::needs_auto_refresh(&state, None),
        Some(DeviceKind::UsbHeadset)
    );
    // Same selection, never read: read it.
    assert_eq!(
        discovery::needs_auto_refresh(&state, Some(&headset)),
        Some(DeviceKind::UsbHeadset)
    );
    // Same selection, already read: leave it.
    let read = state.map_device_by_id(&headset, |d| {
        d.with_telemetry(Some(80), Some("v1.1.4".into()))
    });
    assert_eq!(discovery::needs_auto_refresh(&read, Some(&headset)), None);
    // A paired but disconnected peer is never paged automatically.
    let offline = bluetooth_devices_from_peers(
        &[peer("C8:24:78:8D:23:D7", "HECATE", true, false)],
        &[],
        &[],
    );
    let bt_only = AppState::default().with_devices_of(&DeviceKind::ALL, offline);
    assert_eq!(discovery::needs_auto_refresh(&bt_only, None), None);
}

#[test]
fn bluetooth_read_marks_the_link_online() {
    let state = AppState::default().with_devices_of(
        &DeviceKind::ALL,
        vec![
            ConnectedDevice::usb_dongle(Some("R1"), true),
            ConnectedDevice::bluetooth("C8:24:78:8D:23:D7", None, BtLinkKind::Rfcomm, false),
        ],
    );
    let bt_online = |s: &AppState| s.first_of(DeviceKind::Bluetooth).unwrap().online;
    assert!(!bt_online(&state), "paired but disconnected");
    let readout = BtReadout {
        battery: Some(80),
        ..BtReadout::default()
    };
    let read = apply_bt_readout(
        &state,
        Some("bt:C8:24:78:8D:23:D7"),
        &readout,
        BtLinkKind::Rfcomm,
    );
    assert!(bt_online(&read), "a successful read is a live link");
}
