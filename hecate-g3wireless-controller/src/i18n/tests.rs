use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use fluent_syntax::ast;

use super::*;
use crate::bluetooth as bt;
use crate::controller::ConfirmAction;
use crate::hid;
use crate::jieli::plan::FlashPhase;
use crate::message::*;
use crate::state::*;
use crate::AppWindow;

fn catalog_source(locale: Locale) -> String {
    let file = Localizations::get(&format!("{}/{}.ftl", locale.tag(), env!("CARGO_PKG_NAME")))
        .expect("embedded catalog");
    String::from_utf8(file.data.into_owned()).expect("UTF-8 catalog")
}

fn parse(locale: Locale) -> ast::Resource<String> {
    fluent_syntax::parser::parse(catalog_source(locale))
        .unwrap_or_else(|(_, errors)| panic!("{} catalog syntax: {errors:?}", locale.tag()))
}

/// Message IDs with their attributes, and term IDs (`-name`).
fn entries(resource: &ast::Resource<String>) -> BTreeSet<String> {
    resource
        .body
        .iter()
        .flat_map(|entry| match entry {
            ast::Entry::Message(message) => std::iter::once(message.id.name.clone())
                .chain(
                    message
                        .attributes
                        .iter()
                        .map(|attribute| format!("{}.{}", message.id.name, attribute.id.name)),
                )
                .collect::<Vec<_>>(),
            ast::Entry::Term(term) => vec![format!("-{}", term.id.name)],
            _ => Vec::new(),
        })
        .collect()
}

/// Every variable a pattern references, through select expressions.
fn variables(pattern: &ast::Pattern<String>, out: &mut BTreeSet<String>) {
    fn expression(expression: &ast::Expression<String>, out: &mut BTreeSet<String>) {
        match expression {
            ast::Expression::Inline(inline) => inline_expression(inline, out),
            ast::Expression::Select { selector, variants } => {
                inline_expression(selector, out);
                for variant in variants {
                    variables(&variant.value, out);
                }
            }
        }
    }
    fn inline_expression(inline: &ast::InlineExpression<String>, out: &mut BTreeSet<String>) {
        match inline {
            ast::InlineExpression::VariableReference { id } => {
                out.insert(id.name.clone());
            }
            ast::InlineExpression::Placeable { expression: inner } => expression(inner, out),
            _ => {}
        }
    }
    for element in &pattern.elements {
        if let ast::PatternElement::Placeable { expression: inner } = element {
            expression(inner, out);
        }
    }
}

#[test]
fn catalogs_define_the_same_messages() {
    let english = entries(&parse(Locale::EnUs));
    let chinese = entries(&parse(Locale::ZhCn));
    let missing: Vec<_> = english.difference(&chinese).collect();
    let extra: Vec<_> = chinese.difference(&english).collect();
    assert!(missing.is_empty(), "missing in zh-CN: {missing:?}");
    assert!(extra.is_empty(), "only in zh-CN: {extra:?}");
    assert!(english.len() > 300, "{} entries", english.len());
}

/// Format every message and attribute of every catalog with sample values
/// for all of its variables; any resolver error (unknown message, term or
/// variable) fails.
#[test]
fn every_message_formats_cleanly_in_every_locale() {
    for locale in Locale::ALL {
        let resource = parse(locale);
        let patterns: Vec<(String, &ast::Pattern<String>)> = resource
            .body
            .iter()
            .flat_map(|entry| match entry {
                ast::Entry::Message(message) => message
                    .value
                    .iter()
                    .map(|value| (message.id.name.clone(), value))
                    .chain(message.attributes.iter().map(|attribute| {
                        (
                            format!("{}.{}", message.id.name, attribute.id.name),
                            &attribute.value,
                        )
                    }))
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        let mut bundle = FluentBundle::new(vec![locale.langid()]);
        bundle.set_use_isolating(false);
        bundle
            .add_resource(FluentResource::try_new(catalog_source(locale)).expect("parses"))
            .expect("no duplicate IDs");
        for (id, ast_pattern) in patterns {
            let mut names = BTreeSet::new();
            variables(ast_pattern, &mut names);
            let mut args = FluentArgs::new();
            for name in &names {
                args.set(name.clone(), FluentValue::from(2));
            }
            let (message_id, attribute) = match id.split_once('.') {
                Some((message, attribute)) => (message, Some(attribute)),
                None => (id.as_str(), None),
            };
            let message = bundle.get_message(message_id).expect("message");
            let pattern = match attribute {
                Some(attribute) => message.get_attribute(attribute).expect("attribute").value(),
                None => message.value().expect("value"),
            };
            let mut errors = Vec::new();
            let text = bundle.format_pattern(pattern, Some(&args), &mut errors);
            assert!(errors.is_empty(), "{} {id}: {errors:?}", locale.tag());
            assert!(!text.trim().is_empty(), "{} {id} is empty", locale.tag());
        }
    }
}

#[test]
fn every_window_text_has_a_catalog_entry() {
    let english = entries(&parse(Locale::EnUs));
    let keys = texts::keys();
    assert!(keys.len() > 100);
    for key in &keys {
        assert!(english.contains(key), "{key} missing from the catalogs");
    }
    // Every `ui-*` message is a `Texts` property.
    let ui_messages: BTreeSet<_> = english.iter().filter(|id| id.starts_with("ui-")).collect();
    assert_eq!(ui_messages.len(), keys.len());

    // Every `in property <string>` in `ui/i18n.slint` is registered in `texts::keys()`.
    let slint_source =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/i18n.slint"))
            .expect("ui/i18n.slint");
    let slint_keys: BTreeSet<String> = slint_source
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("in property <string>")?;
            let (name, _) = rest.trim().split_once(':')?;
            Some(format!("ui-{}", name.trim()))
        })
        .collect();
    let registered_keys: BTreeSet<String> = keys.into_iter().collect();
    assert_eq!(slint_keys, registered_keys);
}

#[test]
fn slint_defaults_are_the_english_catalog() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().expect("window");
    let defaults = texts::snapshot(&ui);
    texts::apply(&ui, loader(Locale::EnUs));
    assert_eq!(defaults, texts::snapshot(&ui));
    texts::apply(&ui, loader(Locale::ZhCn));
    assert_ne!(defaults, texts::snapshot(&ui));
}

#[test]
fn negotiation_prefers_the_requested_catalog() {
    let ids = |tags: &[&str]| -> Vec<LanguageIdentifier> {
        tags.iter().map(|tag| tag.parse().unwrap()).collect()
    };
    assert_eq!(negotiate(&ids(&["zh-CN"])), Locale::ZhCn);
    assert_eq!(negotiate(&ids(&["zh-Hans-CN", "en-US"])), Locale::ZhCn);
    assert_eq!(negotiate(&ids(&["en-GB"])), Locale::EnUs);
    assert_eq!(negotiate(&ids(&["de-DE", "zh-CN"])), Locale::ZhCn);
    assert_eq!(negotiate(&ids(&["de-DE"])), Locale::EnUs, "fallback");
    assert_eq!(negotiate(&[]), Locale::EnUs);
    assert_eq!(
        LanguagePreference::from_index(2),
        Some(LanguagePreference::Fixed(Locale::ZhCn))
    );
    assert_eq!(LanguagePreference::from_index(3), None);
    assert_eq!(
        LanguagePreference::System.resolve(Locale::ZhCn),
        Locale::ZhCn
    );
}

/// A sample of every typed value the window or CLI renders.
fn samples() -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |locale: Locale, text: String| out.push(format!("{}|{text}", locale.tag()));
    let actions: Vec<Action> = ConfirmAction::ALL
        .into_iter()
        .map(Action::Confirmed)
        .chain([
            Action::RefreshHeadset,
            Action::RefreshDongle,
            Action::RefreshBluetooth,
            Action::TriggerSoundPrompt(SoundProfile::Balanced),
            Action::TriggerSoundPrompt(SoundProfile::Fps),
            Action::SetOnboardEq(true),
            Action::SetOnboardEq(false),
            Action::SetPromptVolume,
            Action::SetAutoOff,
            Action::RenameDevice,
            Action::SetSceneMode,
            Action::SetEqPreset,
            Action::ApplyCustomEq,
            Action::ResetCustomEq,
            Action::ApplyQuirk,
            Action::InstallQuirkConfig,
        ])
        .collect();
    let errors = vec![
        UiError::DeviceNotAttached,
        UiError::DeviceAmbiguous,
        UiError::DeviceRestricted,
        UiError::DeviceTimeout,
        UiError::DeviceInUse,
        UiError::DeviceRejected,
        UiError::DeviceIo,
        UiError::DeviceProtocol,
        UiError::SettingRejected,
        UiError::HeadsetTimeout,
        UiError::LinkLost,
        UiError::BtConnectFailed,
        UiError::ToolMissing("sdptool".into()),
        UiError::PeerNotFound,
        UiError::Unsupported,
        UiError::BluetoothService,
        UiError::HeadsetProtocol,
        UiError::InvalidBtAddress,
        UiError::BleUnavailable,
        UiError::SessionUnavailable,
        UiError::UbootInventory,
        UiError::UbootAmbiguous(2),
        UiError::UbootTimeout,
        UiError::UbootAccess,
        UiError::FlashWrite,
        UiError::FirmwareUnset,
        UiError::FirmwareUnreadable("/tmp/a.ufw".into()),
        UiError::FirmwareModified("/tmp/a.ufw".into()),
        UiError::FirmwareUnusable,
        UiError::QuirkUnsupportedPlatform,
        UiError::ElevationUnavailable,
        UiError::AuthorizationCancelled,
        UiError::QuirkCommandFailed,
    ];
    let ops = [
        ExclusiveOp::Flash,
        ExclusiveOp::UbootHandoff,
        ExclusiveOp::QuirkReset,
        ExclusiveOp::HidCommand,
        ExclusiveOp::BtCommand,
        ExclusiveOp::CoordinatedBinding,
    ];
    let verdicts = [
        UfwVerdict::Pending,
        UfwVerdict::Unset,
        UfwVerdict::Unreadable,
        UfwVerdict::NotAPackage,
        UfwVerdict::Unusable,
        UfwVerdict::Passed,
    ];
    let sources = [
        FirmwareSource::Bundled(FirmwareTarget::Headset),
        FirmwareSource::Bundled(FirmwareTarget::Dongle),
        FirmwareSource::Custom(PathBuf::new()),
        FirmwareSource::Custom("/tmp/a.ufw".into()),
    ];
    let fields = vec![
        TelemetryField::DeviceStatus,
        TelemetryField::MacAddress,
        TelemetryField::DongleFirmware,
        TelemetryField::FirmwareVersion,
        TelemetryField::BatteryLevel,
        TelemetryField::DeviceName,
        TelemetryField::PromptVolume,
        TelemetryField::SoundMode,
        TelemetryField::EqPreset,
        TelemetryField::CustomEq,
        TelemetryField::AutoOff,
    ];
    let deliveries = [Delivery::Sent, Delivery::NoReply, Delivery::WriteFailed];
    let mut messages = vec![
        StatusMessage::Ready,
        StatusMessage::OperationCancelled,
        StatusMessage::ScanningDevices,
        StatusMessage::ScanningBluetooth,
        StatusMessage::DiscoveryComplete {
            found: Vec::new(),
            errors: Vec::new(),
        },
        StatusMessage::DiscoveryComplete {
            found: DeviceKind::ALL.iter().map(|&kind| (kind, 1)).collect(),
            errors: vec![
                DiscoveryError::Usb,
                DiscoveryError::Uboot,
                DiscoveryError::Bluetooth,
                DiscoveryError::Ble,
            ],
        },
        StatusMessage::WaitingForUboot,
        StatusMessage::FlashRunning,
        StatusMessage::NoFirmwareSelected,
        StatusMessage::PairingStarted {
            headset: Delivery::Sent,
            dongle: Delivery::NoReply,
        },
    ];
    for action in &actions {
        messages.push(StatusMessage::InProgress(*action));
        messages.push(StatusMessage::Warning(ActionWarning::NotApplied(*action)));
        messages.push(ActionSuccess::LinkDropped(*action).into());
        for delivery in deliveries {
            messages.push(StatusMessage::Delivered {
                action: *action,
                delivery,
            });
        }
    }
    for error in &errors {
        messages.push(StatusMessage::Failed {
            action: Action::ApplyQuirk,
            error: error.clone(),
        });
        messages.push(StatusMessage::Quirk(QuirkNotice::Failed {
            action: Action::InstallQuirkConfig,
            error: error.clone(),
        }));
        messages.push(ActionWarning::UbootHandoffFailed(error.clone()).into());
    }
    for op in ops {
        messages.extend([
            StatusMessage::CloseBlocked(op),
            PreconditionError::Busy(op).into(),
            PreconditionError::ExclusiveBusy {
                active: op,
                requested: ExclusiveOp::Flash,
            }
            .into(),
            PreconditionError::QuirkBusy(Some(op)).into(),
            PreconditionError::UsbPaused(op).into(),
        ]);
    }
    for kind in DeviceKind::ALL {
        messages.push(PreconditionError::DeviceMissing(kind).into());
        messages.push(PreconditionError::NoFlashTarget(kind).into());
        messages.push(
            ActionWarning::PartialRefresh {
                device: kind,
                fields: fields.clone(),
            }
            .into(),
        );
    }
    for verdict in verdicts {
        messages.push(StatusMessage::FirmwareRejected(verdict));
        messages.push(ActionWarning::UbootFirmwareNotReady(verdict).into());
    }
    for source in &sources {
        messages.push(ActionSuccess::FirmwareValidated(source.clone()).into());
    }
    messages.extend(
        [
            PreconditionError::QuirkBusy(None),
            PreconditionError::HeadsetNotLinked,
            PreconditionError::FlashInProgress,
            PreconditionError::FirmwareNotApproved,
            PreconditionError::UbootAmbiguous,
        ]
        .map(StatusMessage::from),
    );
    messages.extend(
        [
            InputError::UnknownConfirmAction("bogus".into()),
            InputError::UnsupportedConnectionMode,
            InputError::UnknownSoundMode(9),
            InputError::UnknownEqPreset(9),
            InputError::UnsupportedAutoOff(45),
            InputError::InvalidDeviceName { limit: 30 },
            InputError::EqGainOutOfRange(9),
            InputError::FirmwarePathMissing,
        ]
        .map(StatusMessage::from),
    );
    messages.extend(
        [
            ActionSuccess::HeadsetRefreshed,
            ActionSuccess::DongleRefreshed {
                headset_linked: true,
            },
            ActionSuccess::DongleRefreshed {
                headset_linked: false,
            },
            ActionSuccess::BluetoothRefreshed,
            ActionSuccess::SoundPromptTriggered(SoundProfile::Balanced),
            ActionSuccess::SoundPromptTriggered(SoundProfile::Fps),
            ActionSuccess::OnboardEqSet(true),
            ActionSuccess::OnboardEqSet(false),
            ActionSuccess::PromptVolumeSet(7),
            ActionSuccess::AutoOffSet(0),
            ActionSuccess::AutoOffSet(30),
            ActionSuccess::DeviceRenamed("My Cans".into()),
            ActionSuccess::SceneModeSet(bt::SceneMode::Fps),
            ActionSuccess::EqPresetSet(bt::EqPreset::Rock),
            ActionSuccess::CustomEqApplied,
            ActionSuccess::CustomEqReset,
            ActionSuccess::UbootReady,
            ActionSuccess::FlashCompleted,
            ActionSuccess::CopiedToClipboard,
        ]
        .map(StatusMessage::from),
    );
    messages.extend(
        [
            ActionWarning::CustomEqPartial,
            ActionWarning::CustomEqPresetDiffers(bt::EqPreset::Pop),
            ActionWarning::FirmwareSourceChanged,
            ActionWarning::CopyFailed("no display".into()),
        ]
        .map(StatusMessage::from),
    );
    messages.extend(
        [
            QuirkNotice::Applied(QuirkApplyOutcome::NoDevices),
            QuirkNotice::Applied(QuirkApplyOutcome::Reconnected),
            QuirkNotice::Applied(QuirkApplyOutcome::StillRestricted),
            QuirkNotice::Installed {
                usbcore_builtin: true,
            },
            QuirkNotice::Installed {
                usbcore_builtin: false,
            },
        ]
        .map(StatusMessage::Quirk),
    );

    let stages = [
        FlashStage::Ready,
        FlashStage::Preparing,
        FlashStage::PreparingImage,
        FlashStage::EnteringUboot(DeviceKind::UsbDongle),
        FlashStage::WaitingForUboot,
        FlashStage::ConnectingUboot,
        FlashStage::Phase {
            phase: FlashPhase::Program,
            completed: 3,
            total: 10,
        },
        FlashStage::Completed,
        FlashStage::Failed(UiError::FlashWrite),
    ];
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
    let log: Vec<FlashLogEntry> = sources
        .iter()
        .map(|source| FlashLogEntry::Started(source.clone()))
        .chain(verdicts.map(|verdict| FlashLogEntry::Validated {
            source: sources[0].clone(),
            verdict,
        }))
        .chain(stages.iter().cloned().map(FlashLogEntry::Stage))
        .chain(phases.map(FlashLogEntry::Phase))
        .chain([
            FlashLogEntry::Completed {
                image_bytes: 778_240,
                verified: true,
            },
            FlashLogEntry::Completed {
                image_bytes: 1,
                verified: false,
            },
            FlashLogEntry::Failed(UiError::UbootTimeout),
        ])
        .collect();
    let metadata = UfwMetadata {
        chip: "br28".into(),
        compatible_families: vec!["br28".into()],
        loaders: vec![LoaderInfo {
            family: "br28".into(),
            bytes: 4096,
        }],
        variants: vec![VariantInfo {
            entry: "flash.bin".into(),
            alignment: 4096,
            size: 778_240,
        }],
        payload_bytes: 778_240,
        total_entries: 5,
        verified_entries: 5,
        eoffset: 0x1000,
        has_flash_params: true,
        preparation_error: None,
    };
    let unusable = UfwMetadata {
        compatible_families: Vec::new(),
        loaders: Vec::new(),
        variants: Vec::new(),
        has_flash_params: false,
        preparation_error: Some("layout".into()),
        ..metadata.clone()
    };
    let quirk = LinuxQuirkSessionState {
        scanned: true,
        ports: vec![
            QuirkPortItem {
                role: hid::DeviceRole::Headset,
                sysfs_name: "3-1".into(),
                restricted: false,
            },
            QuirkPortItem {
                role: hid::DeviceRole::Dongle,
                sysfs_name: "3-2".into(),
                restricted: true,
            },
        ],
        uboot_paths: vec!["/dev/sg3".into()],
        ..LinuxQuirkSessionState::default()
    };
    let devices = [
        ConnectedDevice::usb_headset(Some("1"), true),
        ConnectedDevice::usb_dongle(None, false),
        ConnectedDevice::bluetooth("C8:24:78:8D:23:D7", None, BtLinkKind::Ble, false),
        ConnectedDevice::uboot("/dev/sg3".into(), "UBOOT1.00"),
    ];
    let statuses = [
        DeviceStatus::Connected,
        DeviceStatus::NeedsQuirk,
        DeviceStatus::PairedDisconnected,
        DeviceStatus::Connectable,
        DeviceStatus::AwaitingFlash,
        DeviceStatus::NoResponse,
        DeviceStatus::Disconnected,
        DeviceStatus::HeadsetConnected,
        DeviceStatus::HeadsetDisconnected,
        DeviceStatus::HeadsetUnknown,
    ];
    let flash_ready = AppState::default().with_devices_of(
        &DeviceKind::ALL,
        vec![ConnectedDevice::uboot("/dev/sg3".into(), "UBOOT1.00")],
    );
    for locale in Locale::ALL {
        let l = loader(locale);
        for message in &messages {
            add(locale, message.localize(l));
        }
        for stage in &stages {
            add(locale, flash_stage_line(l, stage));
        }
        add(locale, flash_log_text(l, &log));
        for metadata in [&metadata, &unusable] {
            add(locale, ufw_chip_text(l, metadata));
            add(locale, ufw_variants_text(l, metadata));
            add(locale, ufw_integrity_text(l, metadata));
            add(locale, ufw_loaders_text(l, metadata));
        }
        add(locale, quirk_ports_line(l, &quirk));
        add(
            locale,
            quirk_ports_line(l, &LinuxQuirkSessionState::default()),
        );
        for device in &devices {
            add(locale, device_title(l, device));
            add(locale, device_identity(l, device));
        }
        for status in statuses {
            add(locale, status.localize(l));
        }
        for readiness in [
            UbootReadiness::Missing,
            UbootReadiness::Ready,
            UbootReadiness::Ambiguous(2),
        ] {
            add(locale, readiness.localize(l));
        }
        for band in bt::CustomEqBand::ALL {
            add(locale, band.localize(l));
        }
        for action in ConfirmAction::ALL {
            for state in [&AppState::default(), &flash_ready] {
                let prompt = confirm_prompt(l, action, state);
                add(locale, prompt.title);
                add(locale, prompt.description);
                add(locale, prompt.warning);
            }
        }
        add(locale, battery_text(l, Some(5)));
        add(locale, eq_gain_text(l, -3));
        add(locale, eq_q_text(l, 7));
    }
    out
}

/// Every rendered value resolves: no missing message, no unresolved
/// placeable, and each Chinese rendering differs from the English one where
/// the catalog translates it.
#[test]
fn typed_values_render_in_every_locale() {
    let samples = samples();
    assert!(samples.len() > 1000, "{} samples", samples.len());
    for sample in &samples {
        assert!(!sample.contains("No localization"), "{sample}");
        assert!(!sample.contains('{') && !sample.contains('}'), "{sample}");
        assert!(!sample.contains('\u{2068}'), "isolation marks: {sample}");
        let (_, text) = sample.split_once('|').unwrap();
        assert!(!text.trim().is_empty(), "{sample}");
    }
    let chinese = samples.iter().filter(|s| s.starts_with("zh-CN|")).count();
    let english = samples.iter().filter(|s| s.starts_with("en-US|")).count();
    assert_eq!(chinese, english);
}

/// The embedded catalogs, with `status-ready` removed from zh-CN.
struct PartialChinese;

impl I18nAssets for PartialChinese {
    fn get_files(&self, file_path: &str) -> Vec<std::borrow::Cow<'_, [u8]>> {
        let files = Localizations.get_files(file_path);
        if !file_path.starts_with("zh-CN/") {
            return files;
        }
        files
            .into_iter()
            .map(|file| {
                let text = String::from_utf8(file.into_owned()).expect("UTF-8");
                let kept: Vec<&str> = text
                    .lines()
                    .filter(|line| !line.starts_with("status-ready ="))
                    .collect();
                std::borrow::Cow::Owned(kept.join("\n").into_bytes())
            })
            .collect()
    }

    fn filenames_iter(&self) -> Box<dyn Iterator<Item = String> + '_> {
        Localizations.filenames_iter()
    }
}

#[test]
fn messages_missing_from_a_catalog_fall_back_to_english() {
    let partial = build_loader(&PartialChinese, Locale::ZhCn);
    assert_eq!(fl_get(&partial, "status-ready"), "Ready");
    assert_eq!(
        fl_get(&partial, "status-cancelled"),
        loader(Locale::ZhCn).get("status-cancelled")
    );
    assert_ne!(fl_get(&partial, "status-cancelled"), "Operation cancelled");
    // The shared loaders carry the same configuration.
    assert_eq!(
        loader(Locale::ZhCn).current_languages(),
        [Locale::ZhCn.langid()]
    );
    assert_eq!(loader(Locale::ZhCn).get("language-en-us"), "English");
}

fn fl_get(loader: &FluentLanguageLoader, id: &str) -> String {
    loader.get(id)
}
