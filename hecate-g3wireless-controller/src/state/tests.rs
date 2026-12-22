use super::*;
use crate::i18n::texts;
use crate::message::{ActionSuccess, QuirkApplyOutcome};
use crate::Texts;

fn english() -> &'static FluentLanguageLoader {
    i18n::loader(Locale::EnUs)
}

fn four_devices() -> Vec<ConnectedDevice> {
    vec![
        ConnectedDevice::uboot(PathBuf::from("/dev/sg3"), "UBOOT1.00"),
        ConnectedDevice::bluetooth(
            "C8:24:78:8D:23:D7",
            Some("HECATE G3 Wireless"),
            BtLinkKind::Rfcomm,
            true,
        ),
        ConnectedDevice::usb_dongle(Some("2021081720"), true),
        ConnectedDevice::usb_headset(Some("2021081721"), true),
    ]
}

#[test]
fn partial_refresh_keeps_other_kinds_and_selection() {
    let state = AppState::default().with_devices_of(&DeviceKind::ALL, four_devices());
    let bt_id = state.first_of(DeviceKind::Bluetooth).unwrap().id.clone();
    let state = state.with_selected(&bt_id);
    let state = state.map_device(DeviceKind::UsbHeadset, |d| {
        d.with_telemetry(Some(80), Some("1.1.4".into()))
    });
    // A USB rescan without the dongle keeps Bluetooth and UBOOT entries.
    let state = state.with_devices_of(
        &[DeviceKind::UsbHeadset, DeviceKind::UsbDongle],
        vec![ConnectedDevice::usb_headset(Some("2021081721"), true)],
    );
    assert_eq!(state.devices.len(), 3);
    assert!(!state.has(DeviceKind::UsbDongle));
    assert_eq!(state.selected_id.as_deref(), Some(bt_id.as_str()));
    assert_eq!(state.selected_index(), 1);
    let headset = state.first_of(DeviceKind::UsbHeadset).unwrap();
    assert_eq!(headset.battery_percent, Some(80));
    // Losing the selected entry falls back to the first entry.
    let state = state.with_devices_of(&[DeviceKind::Bluetooth], Vec::new());
    assert_eq!(
        state.selected().map(|d| d.kind),
        Some(DeviceKind::UsbHeadset)
    );
}

#[test]
fn usb_entries_without_serial_keep_a_structured_identity() {
    let device = ConnectedDevice::usb_headset(None, false);
    assert_eq!(device.id, "usb-headset:no-serial");
    assert_eq!(device.identity, None);
    assert_eq!(device.name, None);
    assert_eq!(device.status, DeviceStatus::NeedsQuirk);
    assert_eq!(device.tone(), Tone::Warning);
    let item = device.to_sidebar_item(english());
    assert_eq!(item.identity_text, "Serial: none");
    assert_eq!(item.name, "HECATE G3 Wireless");
    assert_eq!(item.title, "HECATE G3 Wireless — USB Headset");
}

#[test]
fn uboot_target_requires_unambiguous_choice() {
    let two = vec![
        ConnectedDevice::uboot(PathBuf::from("/dev/sg3"), "UBOOT1.00"),
        ConnectedDevice::uboot(PathBuf::from("/dev/sg4"), "UBOOT1.00"),
    ];
    let state = AppState::default().with_devices_of(&DeviceKind::ALL, two);
    assert_eq!(
        state.uboot_target().map(|d| d.id.as_str()),
        Some("uboot:/dev/sg3")
    );
    let state = state.with_selected("uboot:/dev/sg4");
    assert_eq!(
        state.uboot_target().map(|d| d.id.as_str()),
        Some("uboot:/dev/sg4")
    );
    let state = state
        .with_devices_of(&[], vec![ConnectedDevice::usb_headset(Some("1"), true)])
        .with_selected("usb-headset:1");
    assert!(state.uboot_target().is_none());
    assert_eq!(state.uboot_readiness(), UbootReadiness::Ambiguous(2));
    assert!(state
        .uboot_readiness()
        .localize(english())
        .contains("2 update-mode devices"));
}

#[test]
fn eq_band_edits_round_trip_into_bulk_settings() {
    let bt = BluetoothSessionState::default().with_band_edit(1, 9, 10);
    assert_eq!(bt.eq_bands[1].gain_db, 6, "gain clamps to +6 dB");
    let settings = eq_settings_from_bands(&bt.eq_bands, None).unwrap();
    assert_eq!(settings.records[1].gain.encoded(), 12);
    assert_eq!(settings.records[1].q, 10);
    assert_eq!(settings.records[0].q, eq_default_q());
    assert_eq!(eq_bands_from_settings(&settings), bt.eq_bands);
    let out_of_range = [EqBand {
        gain_db: 300,
        ..bt.eq_bands[0]
    }];
    assert_eq!(
        eq_settings_from_bands(&out_of_range, None),
        Err(InputError::EqGainOutOfRange(300))
    );
}

#[test]
fn custom_firmware_source_never_falls_back_to_bundled() {
    let unset = FirmwareSource::resolve(FirmwareTarget::Dongle, false, "  ");
    assert_eq!(unset, FirmwareSource::Custom(PathBuf::new()));
    assert!(unset.is_unset());
    assert_eq!(
        FirmwareSource::resolve(FirmwareTarget::Headset, false, "/tmp/x.ufw"),
        FirmwareSource::Custom(PathBuf::from("/tmp/x.ufw"))
    );
    assert_eq!(
        FirmwareSource::resolve(FirmwareTarget::Headset, true, "/tmp/x.ufw"),
        FirmwareSource::Bundled(FirmwareTarget::Headset)
    );
    let log = (0..250).fold(FirmwareSessionState::default(), |s, i| {
        s.with_log(FlashLogEntry::Completed {
            image_bytes: i,
            verified: true,
        })
    });
    assert_eq!(log.log.len(), FirmwareSessionState::LOG_LIMIT);
    assert_eq!(
        log.log.last(),
        Some(&FlashLogEntry::Completed {
            image_bytes: 249,
            verified: true
        })
    );
}

fn valid_metadata() -> UfwMetadata {
    UfwMetadata {
        chip: "br28".into(),
        compatible_families: vec!["br28".into()],
        loaders: Vec::new(),
        variants: vec![VariantInfo {
            entry: "flash.bin".into(),
            alignment: 4096,
            size: 1024,
        }],
        payload_bytes: 2048,
        total_entries: 3,
        verified_entries: 3,
        eoffset: 0x1000,
        has_flash_params: true,
        preparation_error: None,
    }
}

#[test]
fn source_edits_revoke_the_pinned_approval() {
    let bundled = FirmwareSource::Bundled(FirmwareTarget::Headset);
    let approved = FirmwareSessionState {
        ufw: UfwState::Inspected(valid_metadata()),
        inspected: Some(PinnedFirmware::new(bundled, b"image")),
        ..FirmwareSessionState::default()
    };
    assert!(approved.approved().is_some());
    assert_eq!(approved.ufw.verdict(), UfwVerdict::Passed);
    // Same source: approval survives.
    let same = approved.with_source(FirmwareTarget::Headset, true, "/ignored".into());
    assert!(same.approved().is_some());
    // Switching to an empty custom path invalidates instead of falling back.
    let custom = approved.with_source(FirmwareTarget::Headset, false, String::new());
    assert!(custom.approved().is_none() && !custom.ufw.is_valid());
    assert_eq!(custom.ufw, UfwState::Unset);
    // Switching target invalidates.
    let dongle = approved.with_source(FirmwareTarget::Dongle, true, String::new());
    assert!(dongle.inspected.is_none());
    assert_eq!(dongle.ufw, UfwState::Pending);
    let pinned = PinnedFirmware::new(FirmwareSource::Custom("/a.ufw".into()), b"abc");
    assert!(pinned.matches(b"abc") && !pinned.matches(b"abd"));
    // An unpreparable package is inspected but unusable.
    let unusable = UfwState::Inspected(UfwMetadata {
        preparation_error: Some("bad layout".into()),
        ..valid_metadata()
    });
    assert_eq!(unusable.verdict(), UfwVerdict::Unusable);
}

#[test]
fn exclusive_operations_do_not_overlap() {
    let state = AppState::default();
    let flashing = state.try_begin_exclusive(ExclusiveOp::Flash).unwrap();
    assert!(flashing.usb_busy());
    assert_eq!(flashing.close_blocker(), Some(ExclusiveOp::Flash));
    let refused = flashing
        .try_begin_exclusive(ExclusiveOp::QuirkReset)
        .unwrap_err();
    assert_eq!(
        refused,
        PreconditionError::ExclusiveBusy {
            active: ExclusiveOp::Flash,
            requested: ExclusiveOp::QuirkReset
        }
    );
    // Releasing another op is a no-op.
    assert_eq!(flashing.end_exclusive(ExclusiveOp::BtCommand), flashing);
    let idle = flashing.end_exclusive(ExclusiveOp::Flash);
    assert!(!idle.usb_busy() && idle.close_blocker().is_none());
    let bt = idle.try_begin_exclusive(ExclusiveOp::BtCommand).unwrap();
    assert!(
        !bt.usb_busy(),
        "a Bluetooth command leaves USB reads available"
    );
    assert!(bt.close_blocker().is_none());
    let quirk = idle.with_busy(BusyState {
        quirk: true,
        ..idle.busy
    });
    assert!(quirk.quirk_busy());
    assert_eq!(
        quirk.try_begin_exclusive(ExclusiveOp::Flash),
        Err(PreconditionError::QuirkBusy(Some(ExclusiveOp::Flash)))
    );
}

#[test]
fn projection_binds_sidebar_and_views() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().expect("window");
    let state = AppState::default()
        .with_devices_of(&DeviceKind::ALL, four_devices())
        .with_status(ActionSuccess::HeadsetRefreshed);
    let state = AppState {
        headset: HeadsetSessionState {
            battery_percent: Some(77),
            ..state.headset.clone()
        },
        ..state
    };
    project(&ui, None, &state);
    let devices = ui.global::<ShellBridge>().get_devices();
    assert_eq!(devices.row_count(), 4);
    let dongle = devices.row_data(1).unwrap();
    assert_eq!(dongle.transport_tag, "2.4G Dongle");
    assert_eq!(dongle.identity_text, "Serial: 2021081720");
    assert_eq!(
        devices.row_data(2).unwrap().identity_text,
        "MAC: C8:24:78:8D:23:D7"
    );
    assert_eq!(
        ui.global::<ShellBridge>().get_active_device_kind(),
        UiDeviceKind::UsbHeadset
    );
    assert_eq!(
        ui.global::<ShellBridge>().get_status_tone(),
        UiTone::Success
    );
    assert_eq!(
        ui.global::<ShellBridge>().get_status_message(),
        "Headset status refreshed"
    );
    assert_eq!(ui.global::<HeadsetBridge>().get_battery_percent(), 77);
    assert_eq!(ui.global::<HeadsetBridge>().get_battery_text(), "77%");
    assert_eq!(ui.global::<HeadsetBridge>().get_status_text(), "Connected");
    assert!(
        ui.global::<ShellBridge>().get_dongle_also_connected()
            && ui.global::<ShellBridge>().get_headset_also_connected()
    );
    assert!(ui.global::<FirmwareBridge>().get_uboot_device_ready());
    let bands = ui.global::<BluetoothBridge>().get_custom_eq_bands();
    assert_eq!(bands.row_count(), 4);
    let band = bands.row_data(0).unwrap();
    assert_eq!(
        (
            band.label.as_str(),
            band.gain_text.as_str(),
            band.q_text.as_str()
        ),
        ("100 Hz Bass", "Gain: 0 dB", "Q: 0.7")
    );

    // Diff projection leaves unrelated, locally edited widgets alone.
    ui.global::<HeadsetBridge>().set_prompt_volume(1);
    let next = state.with_status(StatusMessage::OperationCancelled);
    project(&ui, Some(&state), &next);
    assert_eq!(ui.global::<HeadsetBridge>().get_prompt_volume(), 1);
    assert_eq!(
        ui.global::<ShellBridge>().get_status_message(),
        "Operation cancelled"
    );

    // A full projection restores the state value.
    project(&ui, None, &next);
    assert_eq!(
        ui.global::<HeadsetBridge>().get_prompt_volume(),
        i32::from(HidAudioSettings::DEFAULT_PROMPT_VOLUME)
    );
    assert_eq!(
        ui.global::<BluetoothBridge>().get_battery(),
        -1,
        "unread battery is not a red 0%"
    );
    assert_eq!(
        ui.global::<BluetoothBridge>().get_battery_text(),
        PLACEHOLDER
    );
}

#[test]
fn projection_exposes_busy_and_link_state() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().expect("window");
    let idle = AppState::default();
    project(&ui, None, &idle);
    assert!(
        !ui.global::<ShellBridge>().get_usb_busy()
            && !ui.global::<ShellBridge>().get_bt_busy()
            && !ui.global::<ShellBridge>().get_quirk_busy()
    );
    assert!(!ui.global::<BluetoothBridge>().get_connected());
    assert_eq!(
        ui.global::<HeadsetBridge>().get_prompt_volume(),
        i32::from(HidAudioSettings::DEFAULT_PROMPT_VOLUME)
    );

    let busy = AppState {
        busy: BusyState {
            usb_jobs: 1,
            bt_jobs: 2,
            quirk: true,
            exclusive: None,
        },
        bluetooth: BluetoothSessionState {
            connected: true,
            prompt_volume: 4,
            ..idle.bluetooth.clone()
        },
        headset: HeadsetSessionState {
            audio: HidAudioSettings {
                prompt_volume: Some(3),
            },
            ..idle.headset.clone()
        },
        linux_quirk: LinuxQuirkSessionState {
            last_result: Some(QuirkNotice::Failed {
                action: crate::message::Action::ApplyQuirk,
                error: UiError::QuirkCommandFailed,
            }),
            ..idle.linux_quirk.clone()
        },
        ..idle.clone()
    };
    // A state value that changed overwrites the local slider edit.
    ui.global::<BluetoothBridge>().set_prompt_volume(9);
    project(&ui, Some(&idle), &busy);
    assert!(
        ui.global::<ShellBridge>().get_usb_busy()
            && ui.global::<ShellBridge>().get_bt_busy()
            && ui.global::<ShellBridge>().get_quirk_busy()
    );
    assert!(ui.global::<BluetoothBridge>().get_connected());
    assert_eq!(ui.global::<BluetoothBridge>().get_prompt_volume(), 4);
    assert_eq!(ui.global::<HeadsetBridge>().get_prompt_volume(), 3);
    assert_eq!(
        ui.global::<QuirkBridge>().get_last_action_tone(),
        UiTone::Danger
    );
    assert!(ui
        .global::<QuirkBridge>()
        .get_last_action_result()
        .starts_with("Applying the USB compatibility fix failed"));
    // A USB-blocking exclusive operation alone also marks USB busy.
    let flashing = idle.try_begin_exclusive(ExclusiveOp::Flash).unwrap();
    project(&ui, Some(&busy), &flashing);
    assert!(ui.global::<ShellBridge>().get_usb_busy() && !ui.global::<ShellBridge>().get_bt_busy());
}

#[test]
fn eq_needs_apply_tracks_preset_and_readback() {
    let fresh = BluetoothSessionState::default();
    assert!(fresh.eq_needs_apply(), "the custom preset is not active");
    let read = BluetoothSessionState {
        eq_readback: Some(CustomEqSettings::baseline()),
        eq_preset: EqPreset::Custom.byte(),
        ..fresh
    };
    assert!(!read.eq_needs_apply());
    let edited = read.with_band_edit(2, 3, EQ_DEFAULT_Q);
    assert!(edited.eq_needs_apply());
    assert!(!edited.with_band_edit(2, 0, EQ_DEFAULT_Q).eq_needs_apply());
}

/// Does `text` contain a CJK ideograph?
fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

#[test]
fn runtime_locale_switch_reprojects_texts_and_state() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().expect("window");
    let english_state = AppState {
        language: LanguagePreference::Fixed(Locale::EnUs),
        linux_quirk: LinuxQuirkSessionState {
            last_result: Some(QuirkNotice::Applied(QuirkApplyOutcome::Reconnected)),
            ..LinuxQuirkSessionState::default()
        },
        ..AppState::default()
    }
    .with_devices_of(&DeviceKind::ALL, four_devices())
    .with_status(ActionSuccess::PromptVolumeSet(7));
    project(&ui, None, &english_state);
    let texts = ui.global::<Texts>();
    assert_eq!(texts.get_app_title(), "HECATE G3 Wireless Controller");
    assert_eq!(
        ui.global::<ShellBridge>().get_status_message(),
        "Prompt volume set to 7"
    );
    assert_eq!(ui.global::<ShellBridge>().get_language_index(), 1);
    // A locally edited, unrelated two-way property survives the switch.
    ui.global::<HeadsetBridge>().set_prompt_volume(2);

    let chinese_state = english_state.with_language(LanguagePreference::Fixed(Locale::ZhCn));
    project(&ui, Some(&english_state), &chinese_state);
    let zh = i18n::loader(Locale::ZhCn);
    let static_text = |key: &str| zh.get(key);
    assert_eq!(texts.get_app_title(), static_text("ui-app-title"));
    assert!(has_cjk(&texts.get_app_title()));
    assert_eq!(
        ui.global::<ShellBridge>().get_status_message(),
        chinese_state.status.message.localize(zh)
    );
    assert!(has_cjk(&ui.global::<ShellBridge>().get_status_message()));
    let sidebar = ui.global::<ShellBridge>().get_devices();
    assert!(has_cjk(&sidebar.row_data(1).unwrap().transport_tag));
    assert!(has_cjk(
        &ui.global::<BluetoothBridge>()
            .get_custom_eq_bands()
            .row_data(0)
            .unwrap()
            .label
    ));
    assert!(has_cjk(
        &ui.global::<QuirkBridge>().get_last_action_result()
    ));
    assert!(has_cjk(
        &ui.global::<FirmwareBridge>().get_flash_stage_text()
    ));
    assert_eq!(ui.global::<ShellBridge>().get_language_index(), 2);
    assert_eq!(ui.global::<HeadsetBridge>().get_prompt_volume(), 2);
    let volume_labels = texts.get_volume_labels();
    assert_eq!(volume_labels.row_count(), 16);
    assert!(has_cjk(&volume_labels.row_data(10).unwrap()));

    // Switching back restores English everywhere.
    project(&ui, Some(&chinese_state), &english_state);
    assert_eq!(texts.get_app_title(), "HECATE G3 Wireless Controller");
    assert_eq!(
        ui.global::<ShellBridge>().get_status_message(),
        "Prompt volume set to 7"
    );
    assert_eq!(
        texts.get_volume_labels().row_data(10).unwrap(),
        "Volume: 10 / 15"
    );
    assert!(!has_cjk(&texts::snapshot(&ui).join("\n")));
}

#[test]
fn system_preference_follows_the_resolved_system_locale() {
    let state = AppState {
        system_locale: Locale::ZhCn,
        ..AppState::default()
    };
    assert_eq!(state.language, LanguagePreference::System);
    assert_eq!(state.locale(), Locale::ZhCn);
    let fixed = state.with_language(LanguagePreference::Fixed(Locale::EnUs));
    assert_eq!(fixed.locale(), Locale::EnUs);
}
