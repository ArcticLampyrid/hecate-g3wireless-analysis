//! Rendering of typed values into catalog text.
//!
//! Every user-facing string is produced here with `fl!`, which checks message
//! IDs and arguments against the `en-US` catalog at compile time. Values
//! interpolated into other messages (device kinds, operations, errors) are
//! rendered first, so each catalog controls its own word order.

use i18n_embed::fluent::FluentLanguageLoader;
use i18n_embed_fl::fl;

use crate::bluetooth as bt;
use crate::controller::{flash_source_kind, ConfirmAction};
use crate::hid;
use crate::jieli::plan::FlashPhase;
use crate::message::{
    Action, ActionSuccess, ActionWarning, Delivery, DiscoveryError, InputError, PreconditionError,
    QuirkApplyOutcome, QuirkNotice, StatusMessage, TelemetryField, UiError,
};
use crate::state::{
    AppState, ConnectedDevice, DeviceKind, DeviceStatus, ExclusiveOp, FirmwareSource,
    FirmwareTarget, FlashLogEntry, FlashStage, LinuxQuirkSessionState, SoundProfile,
    UbootReadiness, UfwMetadata, UfwVerdict, PLACEHOLDER,
};

/// A value with a localized text form.
pub trait Localize {
    fn localize(&self, l: &FluentLanguageLoader) -> String;
}

/// Selector value of a platform-dependent message.
const fn platform() -> &'static str {
    if cfg!(target_os = "linux") {
        "linux"
    } else {
        "other"
    }
}

const fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

const fn mode_key(mode: hid::ConnectionMode) -> &'static str {
    match mode {
        hid::ConnectionMode::Wireless24GHz => "wireless",
        hid::ConnectionMode::Bluetooth => "bluetooth",
        hid::ConnectionMode::WiredUsb => "usb",
    }
}

const fn profile_key(profile: SoundProfile) -> &'static str {
    match profile {
        SoundProfile::Balanced => "music",
        SoundProfile::Fps => "game",
    }
}

const fn switch_key(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

const fn device_key(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::UsbHeadset => "headset",
        DeviceKind::UsbDongle => "dongle",
        DeviceKind::Bluetooth => "bluetooth",
        DeviceKind::Uboot => "uboot",
    }
}

/// Join already rendered items with the catalog's list separator.
pub fn list_text(l: &FluentLanguageLoader, items: impl IntoIterator<Item = String>) -> String {
    items
        .into_iter()
        .collect::<Vec<_>>()
        .join(&fl!(l, "list-separator"))
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

impl Localize for DeviceKind {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::UsbHeadset => fl!(l, "device-kind-usb-headset"),
            Self::UsbDongle => fl!(l, "device-kind-usb-dongle"),
            Self::Bluetooth => fl!(l, "device-kind-bluetooth"),
            Self::Uboot => fl!(l, "device-kind-uboot"),
        }
    }
}

impl Localize for DeviceStatus {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Connected => fl!(l, "device-status-connected"),
            Self::NeedsQuirk => fl!(l, "device-status-needs-quirk"),
            Self::PairedDisconnected => fl!(l, "device-status-paired-disconnected"),
            Self::Connectable => fl!(l, "device-status-connectable"),
            Self::AwaitingFlash => fl!(l, "device-status-awaiting-flash"),
            Self::NoResponse => fl!(l, "device-status-no-response"),
            Self::Disconnected => fl!(l, "device-status-disconnected"),
            Self::HeadsetConnected => fl!(l, "device-status-headset-connected"),
            Self::HeadsetDisconnected => fl!(l, "device-status-headset-disconnected"),
            Self::HeadsetUnknown => fl!(l, "device-status-headset-unknown"),
        }
    }
}

/// The reported name, else the product name of the entry's kind.
pub fn device_name(l: &FluentLanguageLoader, device: &ConnectedDevice) -> String {
    device.name.clone().unwrap_or_else(|| match device.kind {
        DeviceKind::UsbHeadset => fl!(l, "device-name-usb-headset"),
        DeviceKind::UsbDongle => fl!(l, "device-name-usb-dongle"),
        DeviceKind::Bluetooth => fl!(l, "device-name-bluetooth"),
        DeviceKind::Uboot => fl!(l, "device-name-uboot"),
    })
}

/// Serial number or address line of a sidebar entry.
pub fn device_identity(l: &FluentLanguageLoader, device: &ConnectedDevice) -> String {
    match (device.kind, device.identity.as_deref()) {
        (DeviceKind::Bluetooth, identity) => {
            fl!(
                l,
                "device-identity-mac",
                mac = identity.unwrap_or(PLACEHOLDER)
            )
        }
        (DeviceKind::Uboot, identity) => identity.unwrap_or(PLACEHOLDER).to_owned(),
        (_, Some(serial)) => fl!(l, "device-identity-serial", serial = serial),
        (_, None) => fl!(l, "device-identity-no-serial"),
    }
}

/// Workspace header of a selected entry.
pub fn device_title(l: &FluentLanguageLoader, device: &ConnectedDevice) -> String {
    fl!(
        l,
        "device-header-title",
        name = device_name(l, device),
        kind = device.kind.localize(l)
    )
}

/// `80%`, or [`PLACEHOLDER`] when unread.
pub fn battery_text(l: &FluentLanguageLoader, percent: Option<u8>) -> String {
    percent.map_or_else(
        || PLACEHOLDER.to_owned(),
        |percent| fl!(l, "battery-percent", percent = percent),
    )
}

impl Localize for ExclusiveOp {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Flash => fl!(l, "exclusive-op-flash"),
            Self::UbootHandoff => fl!(l, "exclusive-op-uboot-handoff"),
            Self::QuirkReset => fl!(l, "exclusive-op-quirk-reset"),
            Self::HidCommand => fl!(l, "exclusive-op-hid-command"),
            Self::BtCommand => fl!(l, "exclusive-op-bt-command"),
            Self::CoordinatedBinding => fl!(l, "exclusive-op-coordinated-binding"),
        }
    }
}

impl Localize for UbootReadiness {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Missing => fl!(l, "uboot-none"),
            Self::Ready => fl!(l, "uboot-ready"),
            Self::Ambiguous(count) => fl!(l, "uboot-ambiguous", count = (*count)),
        }
    }
}

// ---------------------------------------------------------------------------
// Audio values
// ---------------------------------------------------------------------------

impl Localize for SoundProfile {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Balanced => fl!(l, "scene-mode-music"),
            Self::Fps => fl!(l, "scene-mode-game"),
        }
    }
}

impl Localize for bt::SceneMode {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Balanced => fl!(l, "scene-mode-music"),
            Self::Fps => fl!(l, "scene-mode-game"),
        }
    }
}

impl Localize for bt::EqPreset {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Pop => fl!(l, "eq-preset-pop"),
            Self::Classical => fl!(l, "eq-preset-classical"),
            Self::Rock => fl!(l, "eq-preset-rock"),
            Self::Custom => fl!(l, "eq-preset-custom"),
        }
    }
}

impl Localize for bt::CustomEqBand {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Hz100 => fl!(l, "eq-band-100"),
            Self::Hz500 => fl!(l, "eq-band-500"),
            Self::Hz2000 => fl!(l, "eq-band-2000"),
            Self::Hz8000 => fl!(l, "eq-band-8000"),
        }
    }
}

/// Signed gain badge of a custom-EQ band.
pub fn eq_gain_text(l: &FluentLanguageLoader, gain_db: i16) -> String {
    let gain = if gain_db > 0 {
        format!("+{gain_db}")
    } else {
        gain_db.to_string()
    };
    fl!(l, "eq-gain", gain = gain)
}

/// Q badge of a custom-EQ band; the wire byte is Q x 10.
pub fn eq_q_text(l: &FluentLanguageLoader, q: u8) -> String {
    fl!(l, "eq-q", q = format!("{}.{}", q / 10, q % 10))
}

// ---------------------------------------------------------------------------
// Operations and status
// ---------------------------------------------------------------------------

impl Localize for Action {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Confirmed(action) => confirmed_action_label(l, *action),
            Self::RefreshHeadset => fl!(l, "action-refresh-headset"),
            Self::RefreshDongle => fl!(l, "action-refresh-dongle"),
            Self::RefreshBluetooth => fl!(l, "action-refresh-bluetooth"),
            Self::TriggerSoundPrompt(profile) => {
                fl!(l, "action-sound-prompt", profile = profile_key(*profile))
            }
            Self::SetOnboardEq(on) => fl!(l, "action-onboard-eq", enabled = switch_key(*on)),
            Self::SetPromptVolume => fl!(l, "action-prompt-volume"),
            Self::SetAutoOff => fl!(l, "action-auto-off"),
            Self::RenameDevice => fl!(l, "action-rename"),
            Self::SetSceneMode => fl!(l, "action-scene-mode"),
            Self::SetEqPreset => fl!(l, "action-eq-preset"),
            Self::ApplyCustomEq => fl!(l, "action-apply-custom-eq"),
            Self::ResetCustomEq => fl!(l, "action-reset-custom-eq"),
            Self::ApplyQuirk => fl!(l, "action-apply-quirk"),
            Self::InstallQuirkConfig => fl!(l, "action-install-quirk"),
        }
    }
}

fn confirmed_action_label(l: &FluentLanguageLoader, action: ConfirmAction) -> String {
    use ConfirmAction as A;
    match action {
        A::HeadsetSwitchMode(mode) | A::DongleRemoteSwitchMode(mode) => {
            fl!(l, "action-switch-mode", mode = mode_key(mode))
        }
        A::BtSwitchTo24g => fl!(
            l,
            "action-switch-mode",
            mode = mode_key(hid::ConnectionMode::Wireless24GHz)
        ),
        A::HeadsetPairing | A::BtDongleBinding => fl!(l, "action-headset-pairing"),
        A::CoordinatedPairing | A::BtCoordinatedBinding => fl!(l, "action-coordinated-pairing"),
        A::HeadsetClearBt | A::DongleRemoteClearBt => fl!(l, "action-clear-bt"),
        A::HeadsetFactoryReset => fl!(l, "action-headset-factory-reset"),
        A::HeadsetEnterUboot => fl!(l, "action-headset-enter-uboot"),
        A::DonglePairing => fl!(l, "action-dongle-pairing"),
        A::DongleResetRecord => fl!(l, "action-dongle-reset"),
        A::DongleEnterUboot => fl!(l, "action-dongle-enter-uboot"),
        A::BtRepair => fl!(l, "action-bt-repair"),
        A::BtDisconnect => fl!(l, "action-bt-disconnect"),
        A::BtFactoryReset => fl!(l, "action-bt-reset"),
        A::BtPowerOff => fl!(l, "action-bt-power-off"),
        A::StartUfwFlash => fl!(l, "action-flash"),
    }
}

/// Delivery outcome of a command named by `subject`.
fn delivery_text(l: &FluentLanguageLoader, subject: String, delivery: Delivery) -> String {
    match delivery {
        Delivery::Sent => fl!(l, "delivery-sent", action = subject),
        Delivery::NoReply => fl!(l, "delivery-no-reply", action = subject),
        Delivery::WriteFailed => fl!(l, "delivery-write-failed", action = subject),
    }
}

impl Localize for DiscoveryError {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Usb => fl!(l, "discovery-error-usb"),
            Self::Uboot => fl!(l, "discovery-error-uboot"),
            Self::Bluetooth => fl!(l, "discovery-error-bluetooth"),
            Self::Ble => fl!(l, "discovery-error-ble"),
        }
    }
}

fn discovery_text(
    l: &FluentLanguageLoader,
    found: &[(DeviceKind, usize)],
    errors: &[DiscoveryError],
) -> String {
    let summary = if found.is_empty() {
        fl!(l, "status-discovery-none")
    } else {
        let devices = found
            .iter()
            .map(|(kind, count)| {
                fl!(
                    l,
                    "status-discovery-entry",
                    kind = kind.localize(l),
                    count = (*count)
                )
            })
            .collect::<Vec<_>>()
            .join(&fl!(l, "dot-separator"));
        fl!(l, "status-discovery-found", devices = devices)
    };
    if errors.is_empty() {
        summary
    } else {
        fl!(
            l,
            "status-with-errors",
            summary = summary,
            errors = list_text(l, errors.iter().map(|error| error.localize(l)))
        )
    }
}

impl Localize for StatusMessage {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Ready => fl!(l, "status-ready"),
            Self::OperationCancelled => fl!(l, "status-cancelled"),
            Self::ScanningDevices => fl!(l, "status-scanning-devices"),
            Self::ScanningBluetooth => fl!(l, "status-scanning-bluetooth"),
            Self::DiscoveryComplete { found, errors } => discovery_text(l, found, errors),
            Self::InProgress(Action::ApplyQuirk) => fl!(l, "status-quirk-applying"),
            Self::InProgress(Action::InstallQuirkConfig) => fl!(l, "status-quirk-installing"),
            Self::InProgress(action) => fl!(l, "status-in-progress", action = action.localize(l)),
            Self::WaitingForUboot => fl!(l, "status-waiting-uboot"),
            Self::FlashRunning => fl!(l, "status-flash-running"),
            Self::Succeeded(success) => success.localize(l),
            Self::Delivered { action, delivery } => delivery_text(l, action.localize(l), *delivery),
            Self::PairingStarted { headset, dongle } => fl!(
                l,
                "status-pairing-started",
                headset = delivery_text(l, fl!(l, "pairing-target-headset"), *headset),
                dongle = delivery_text(l, fl!(l, "pairing-target-dongle"), *dongle)
            ),
            Self::Warning(warning) => warning.localize(l),
            Self::Failed { action, error } => failed_text(l, *action, error),
            Self::PreconditionFailed(error) => error.localize(l),
            Self::InvalidInput(error) => error.localize(l),
            Self::CloseBlocked(ExclusiveOp::Flash) => fl!(l, "status-close-blocked-flash"),
            Self::CloseBlocked(op) => fl!(l, "status-close-blocked", operation = op.localize(l)),
            Self::Quirk(notice) => notice.localize(l),
            Self::NoFirmwareSelected => fl!(l, "status-no-firmware-selected"),
            Self::FirmwareRejected(verdict) => {
                fl!(l, "status-firmware-rejected", verdict = verdict.localize(l))
            }
        }
    }
}

fn failed_text(l: &FluentLanguageLoader, action: Action, error: &UiError) -> String {
    fl!(
        l,
        "status-failed",
        action = action.localize(l),
        error = error.localize(l)
    )
}

impl Localize for ActionSuccess {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::HeadsetRefreshed => fl!(l, "success-headset-refreshed"),
            Self::DongleRefreshed { headset_linked } => fl!(
                l,
                "success-dongle-refreshed",
                linked = yes_no(*headset_linked)
            ),
            Self::BluetoothRefreshed => fl!(l, "success-bluetooth-refreshed"),
            Self::SoundPromptTriggered(profile) => {
                fl!(l, "success-sound-prompt", profile = profile_key(*profile))
            }
            Self::OnboardEqSet(on) => fl!(l, "success-onboard-eq", enabled = switch_key(*on)),
            Self::PromptVolumeSet(level) => fl!(l, "success-prompt-volume", level = (*level)),
            Self::AutoOffSet(minutes) => fl!(l, "success-auto-off", minutes = (*minutes)),
            Self::DeviceRenamed(name) => fl!(l, "success-renamed", name = name.as_str()),
            Self::SceneModeSet(mode) => fl!(l, "success-scene-mode", mode = mode.localize(l)),
            Self::EqPresetSet(preset) => {
                fl!(l, "success-eq-preset", preset = preset.localize(l))
            }
            Self::CustomEqApplied => fl!(l, "success-custom-eq-applied"),
            Self::CustomEqReset => fl!(l, "success-custom-eq-reset"),
            Self::LinkDropped(action) => {
                fl!(l, "success-link-dropped", action = action.localize(l))
            }
            Self::UbootReady => fl!(l, "success-uboot-ready"),
            Self::FlashCompleted => fl!(l, "success-flash-completed"),
            Self::FirmwareValidated(source) => {
                fl!(l, "success-firmware-validated", source = source.localize(l))
            }
            Self::CopiedToClipboard => fl!(l, "success-copied"),
        }
    }
}

impl Localize for TelemetryField {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::DeviceStatus => fl!(l, "telemetry-field-device-status"),
            Self::MacAddress => fl!(l, "telemetry-field-mac"),
            Self::DongleFirmware => fl!(l, "telemetry-field-dongle-firmware"),
            Self::FirmwareVersion => fl!(l, "telemetry-field-firmware-version"),
            Self::BatteryLevel => fl!(l, "telemetry-field-battery"),
            Self::DeviceName => fl!(l, "telemetry-field-device-name"),
            Self::PromptVolume => fl!(l, "telemetry-field-prompt-volume"),
            Self::SoundMode => fl!(l, "telemetry-field-sound-mode"),
            Self::EqPreset => fl!(l, "telemetry-field-eq-preset"),
            Self::CustomEq => fl!(l, "telemetry-field-custom-eq"),
            Self::AutoOff => fl!(l, "telemetry-field-auto-off"),
        }
    }
}

impl Localize for ActionWarning {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::PartialRefresh { device, fields } => fl!(
                l,
                "warning-partial-refresh",
                device = device_key(*device),
                fields = list_text(
                    l,
                    fields.iter().map(|field| fl!(
                        l,
                        "telemetry-field-failed",
                        field = field.localize(l)
                    ))
                )
            ),
            Self::NotApplied(action) => {
                fl!(l, "warning-not-applied", action = action.localize(l))
            }
            Self::CustomEqPartial => fl!(l, "warning-custom-eq-partial"),
            Self::CustomEqPresetDiffers(preset) => {
                fl!(l, "warning-custom-eq-preset", preset = preset.localize(l))
            }
            Self::UbootFirmwareNotReady(verdict) => {
                fl!(l, "warning-uboot-not-ready", verdict = verdict.localize(l))
            }
            Self::UbootHandoffFailed(error) => error.localize(l),
            Self::FirmwareSourceChanged => fl!(l, "warning-firmware-source-changed"),
            Self::CopyFailed(error) => fl!(l, "warning-copy-failed", error = error.as_str()),
        }
    }
}

impl Localize for PreconditionError {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Busy(op) => fl!(l, "precondition-busy", operation = op.localize(l)),
            Self::ExclusiveBusy { active, requested } => fl!(
                l,
                "precondition-exclusive-busy",
                active = active.localize(l),
                requested = requested.localize(l)
            ),
            Self::QuirkBusy(Some(requested)) => fl!(
                l,
                "precondition-quirk-busy-before",
                requested = requested.localize(l)
            ),
            Self::QuirkBusy(None) => fl!(l, "precondition-quirk-busy"),
            Self::UsbPaused(op) => fl!(l, "precondition-usb-paused", operation = op.localize(l)),
            Self::DeviceMissing(kind) => {
                fl!(l, "precondition-device-missing", kind = kind.localize(l))
            }
            Self::HeadsetNotLinked => fl!(l, "precondition-headset-not-linked"),
            Self::FlashInProgress => fl!(l, "precondition-flash-in-progress"),
            Self::FirmwareNotApproved => fl!(l, "precondition-firmware-not-approved"),
            Self::UbootAmbiguous => fl!(l, "precondition-uboot-ambiguous"),
            Self::NoFlashTarget(kind) => {
                fl!(l, "precondition-no-flash-target", kind = kind.localize(l))
            }
        }
    }
}

impl Localize for InputError {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::UnknownConfirmAction(id) => {
                fl!(l, "input-unknown-confirm", id = id.as_str())
            }
            Self::UnsupportedConnectionMode => fl!(l, "input-unsupported-mode"),
            Self::UnknownSoundMode(value) => fl!(l, "input-unknown-sound-mode", value = (*value)),
            Self::UnknownEqPreset(value) => fl!(l, "input-unknown-eq-preset", value = (*value)),
            Self::UnsupportedAutoOff(minutes) => {
                fl!(l, "input-unsupported-auto-off", minutes = (*minutes))
            }
            Self::InvalidDeviceName { limit } => {
                fl!(l, "input-invalid-device-name", limit = (*limit))
            }
            Self::EqGainOutOfRange(gain) => fl!(l, "input-eq-gain-out-of-range", gain = (*gain)),
            Self::FirmwarePathMissing => fl!(l, "input-firmware-path-missing"),
        }
    }
}

impl Localize for UiError {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::DeviceNotAttached => fl!(l, "error-device-not-attached"),
            Self::DeviceAmbiguous => fl!(l, "error-device-ambiguous"),
            Self::DeviceRestricted => fl!(l, "error-device-restricted", platform = platform()),
            Self::DeviceTimeout => fl!(l, "error-device-timeout"),
            Self::DeviceInUse => fl!(l, "error-device-in-use"),
            Self::DeviceRejected => fl!(l, "error-device-rejected"),
            Self::DeviceIo => fl!(l, "error-device-io"),
            Self::DeviceProtocol => fl!(l, "error-device-protocol"),
            Self::SettingRejected => fl!(l, "error-setting-rejected"),
            Self::HeadsetTimeout => fl!(l, "error-headset-timeout"),
            Self::LinkLost => fl!(l, "error-link-lost"),
            Self::BtConnectFailed => fl!(l, "error-bt-connect"),
            Self::ToolMissing(tool) => fl!(l, "error-tool-missing", tool = tool.as_str()),
            Self::PeerNotFound => fl!(l, "error-peer-not-found"),
            Self::Unsupported => fl!(l, "error-unsupported"),
            Self::BluetoothService => fl!(l, "error-bluetooth-service"),
            Self::HeadsetProtocol => fl!(l, "error-headset-protocol"),
            Self::InvalidBtAddress => fl!(l, "error-invalid-bt-address"),
            Self::BleUnavailable => fl!(l, "error-ble-unavailable"),
            Self::SessionUnavailable => fl!(l, "error-session-unavailable"),
            Self::UbootInventory => fl!(l, "error-uboot-inventory"),
            Self::UbootAmbiguous(count) => fl!(l, "error-uboot-ambiguous", count = (*count)),
            Self::UbootTimeout => fl!(l, "error-uboot-timeout"),
            Self::UbootAccess => fl!(l, "error-uboot-access", platform = platform()),
            Self::FlashWrite => fl!(l, "error-flash-write"),
            Self::FirmwareUnset => fl!(l, "input-firmware-path-missing"),
            Self::FirmwareUnreadable(path) => fl!(
                l,
                "error-firmware-unreadable",
                path = path.display().to_string()
            ),
            Self::FirmwareModified(path) => fl!(
                l,
                "error-firmware-modified",
                path = path.display().to_string()
            ),
            Self::FirmwareUnusable => fl!(l, "ufw-verdict-unusable"),
            Self::QuirkUnsupportedPlatform => fl!(l, "error-quirk-unsupported"),
            Self::ElevationUnavailable => fl!(l, "error-elevation-unavailable"),
            Self::AuthorizationCancelled => fl!(l, "error-authorization-cancelled"),
            Self::QuirkCommandFailed => fl!(l, "error-quirk-command"),
        }
    }
}

impl Localize for QuirkNotice {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Applied(QuirkApplyOutcome::NoDevices) => fl!(l, "quirk-applied-no-devices"),
            Self::Applied(QuirkApplyOutcome::Reconnected) => fl!(l, "quirk-applied-reconnected"),
            Self::Applied(QuirkApplyOutcome::StillRestricted) => {
                fl!(l, "quirk-applied-restricted")
            }
            Self::Installed {
                usbcore_builtin: true,
            } => fl!(l, "quirk-installed-builtin"),
            Self::Installed {
                usbcore_builtin: false,
            } => fl!(l, "quirk-installed-module"),
            Self::Failed { action, error } => failed_text(l, *action, error),
        }
    }
}

/// The "Connected devices: …" line of the quirk panel.
pub fn quirk_ports_line(l: &FluentLanguageLoader, quirk: &LinuxQuirkSessionState) -> String {
    let ports = if !quirk.scanned {
        fl!(l, "quirk-ports-waiting")
    } else {
        let items: Vec<String> = quirk
            .ports
            .iter()
            .map(|port| {
                let role = match port.role {
                    hid::DeviceRole::Headset => "headset",
                    hid::DeviceRole::Dongle => "dongle",
                };
                if port.restricted {
                    fl!(
                        l,
                        "quirk-port-restricted",
                        role = role,
                        port = port.sysfs_name.as_str()
                    )
                } else {
                    fl!(
                        l,
                        "quirk-port",
                        role = role,
                        port = port.sysfs_name.as_str()
                    )
                }
            })
            .chain(
                quirk
                    .uboot_paths
                    .iter()
                    .map(|path| fl!(l, "quirk-port-uboot", path = path.display().to_string())),
            )
            .collect();
        if items.is_empty() {
            fl!(l, "quirk-ports-none")
        } else {
            items.join(&fl!(l, "quirk-port-separator"))
        }
    };
    fl!(l, "quirk-ports-line", ports = ports)
}

// ---------------------------------------------------------------------------
// Firmware
// ---------------------------------------------------------------------------

impl Localize for FirmwareSource {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Bundled(FirmwareTarget::Headset) => fl!(l, "firmware-source-bundled-headset"),
            Self::Bundled(FirmwareTarget::Dongle) => {
                fl!(l, "firmware-source-bundled-dongle")
            }
            Self::Custom(_) if self.is_unset() => fl!(l, "firmware-source-unset"),
            Self::Custom(path) => path.display().to_string(),
        }
    }
}

impl Localize for UfwVerdict {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Pending => fl!(l, "ufw-verdict-pending"),
            Self::Unset => fl!(l, "input-firmware-path-missing"),
            Self::Unreadable => fl!(l, "ufw-verdict-unreadable"),
            Self::NotAPackage => fl!(l, "ufw-verdict-not-a-package"),
            Self::Unusable => fl!(l, "ufw-verdict-unusable"),
            Self::Passed => fl!(l, "ufw-verdict-passed"),
        }
    }
}

/// `760.0 KB (778240 bytes)`.
pub fn firmware_size_text(l: &FluentLanguageLoader, bytes: usize) -> String {
    fl!(
        l,
        "size-bytes",
        kib = format!("{:.1}", bytes as f64 / 1024.0),
        bytes = bytes
    )
}

/// Chip and compatible loader families of an inspected package.
pub fn ufw_chip_text(l: &FluentLanguageLoader, metadata: &UfwMetadata) -> String {
    let families = if metadata.compatible_families.is_empty() {
        fl!(l, "ufw-families-none")
    } else {
        metadata.compatible_families.join(" / ")
    };
    fl!(
        l,
        "ufw-chip",
        chip = metadata.chip.as_str(),
        families = families
    )
}

/// Image variants the package can produce.
pub fn ufw_variants_text(l: &FluentLanguageLoader, metadata: &UfwMetadata) -> String {
    if metadata.variants.is_empty() {
        return fl!(l, "ufw-no-variants");
    }
    let variants = list_text(
        l,
        metadata.variants.iter().map(|variant| {
            fl!(
                l,
                "ufw-variant",
                entry = variant.entry.as_str(),
                alignment = variant.alignment,
                size = firmware_size_text(l, variant.size)
            )
        }),
    );
    fl!(l, "ufw-variants", variants = variants)
}

/// Member integrity and preparation outcome.
pub fn ufw_integrity_text(l: &FluentLanguageLoader, metadata: &UfwMetadata) -> String {
    match &metadata.preparation_error {
        None => fl!(
            l,
            "ufw-integrity",
            total = metadata.total_entries,
            verified = metadata.verified_entries,
            eoffset = format!("{:#x}", metadata.eoffset),
            params = yes_no(metadata.has_flash_params)
        ),
        Some(error) => fl!(l, "ufw-preparation-failed", error = error.as_str()),
    }
}

/// Bundled RAM loaders that match the package.
pub fn ufw_loaders_text(l: &FluentLanguageLoader, metadata: &UfwMetadata) -> String {
    if metadata.loaders.is_empty() {
        return fl!(l, "ufw-no-loader");
    }
    list_text(
        l,
        metadata.loaders.iter().map(|loader| {
            fl!(
                l,
                "ufw-loader",
                name = loader.family.as_str(),
                bytes = loader.bytes
            )
        }),
    )
}

impl Localize for FlashPhase {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Discover => fl!(l, "flash-phase-discover"),
            Self::RamUpload => fl!(l, "flash-phase-ram-upload"),
            Self::RamReadback => fl!(l, "flash-phase-ram-readback"),
            Self::RamExecute => fl!(l, "flash-phase-ram-execute"),
            Self::Handshake => fl!(l, "flash-phase-handshake"),
            Self::ProductCheck => fl!(l, "flash-phase-product-check"),
            Self::Plan => fl!(l, "flash-phase-plan"),
            Self::Program => fl!(l, "flash-phase-program"),
            Self::Reset => fl!(l, "flash-phase-reset"),
            Self::Complete => fl!(l, "flash-phase-complete"),
        }
    }
}

impl Localize for FlashStage {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Ready => fl!(l, "flash-stage-ready"),
            Self::Preparing => fl!(l, "flash-stage-preparing"),
            Self::PreparingImage => fl!(l, "flash-stage-preparing-image"),
            Self::EnteringUboot(kind) => {
                fl!(l, "flash-stage-entering-uboot", kind = kind.localize(l))
            }
            Self::WaitingForUboot => fl!(l, "status-waiting-uboot"),
            Self::ConnectingUboot => fl!(l, "flash-stage-connecting"),
            Self::Phase {
                phase,
                completed,
                total,
            } => fl!(
                l,
                "flash-stage-phase",
                phase = phase.localize(l),
                completed = (*completed),
                total = (*total)
            ),
            Self::Completed => fl!(l, "flash-stage-completed"),
            Self::Failed(error) => fl!(l, "flash-stage-failed", error = error.localize(l)),
        }
    }
}

/// "Current stage: …" line of the firmware view.
pub fn flash_stage_line(l: &FluentLanguageLoader, stage: &FlashStage) -> String {
    fl!(l, "flash-stage-line", stage = stage.localize(l))
}

impl Localize for FlashLogEntry {
    fn localize(&self, l: &FluentLanguageLoader) -> String {
        match self {
            Self::Started(source) => fl!(l, "flash-log-started", source = source.localize(l)),
            Self::Validated { source, verdict } => fl!(
                l,
                "flash-log-validated",
                source = source.localize(l),
                verdict = verdict.localize(l)
            ),
            Self::Stage(stage) => fl!(l, "flash-log-stage", stage = stage.localize(l)),
            Self::Phase(phase) => fl!(l, "flash-log-stage", stage = phase.localize(l)),
            Self::Completed {
                image_bytes,
                verified,
            } => fl!(
                l,
                "flash-log-completed",
                size = firmware_size_text(l, *image_bytes),
                verified = yes_no(*verified)
            ),
            Self::Failed(error) => fl!(l, "flash-log-failed", error = error.localize(l)),
        }
    }
}

/// The flash log, one entry per line.
pub fn flash_log_text(l: &FluentLanguageLoader, log: &[FlashLogEntry]) -> String {
    log.iter()
        .map(|entry| entry.localize(l))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------------------
// Confirmation dialog
// ---------------------------------------------------------------------------

/// Text of the confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfirmText {
    pub title: String,
    pub description: String,
    pub warning: String,
}

/// Message `id` with its `description` and `warning` attributes.
macro_rules! prompt {
    ($l:expr, $id:tt) => {
        ConfirmText {
            title: fl!($l, $id),
            description: fl!($l, $id, "description"),
            warning: fl!($l, $id, "warning"),
        }
    };
}

/// A mode switch prompt: the title and the warning name the target mode.
macro_rules! mode_prompt {
    ($l:expr, $id:tt, $mode:expr) => {
        ConfirmText {
            title: fl!($l, $id, mode = mode_key($mode)),
            description: fl!($l, $id, "description"),
            warning: fl!($l, $id, "warning", mode = mode_key($mode)),
        }
    };
}

/// The canonical dialog text of `action`; the flash prompt describes the
/// approved image and route of `state`.
pub fn confirm_prompt(
    l: &FluentLanguageLoader,
    action: ConfirmAction,
    state: &AppState,
) -> ConfirmText {
    use ConfirmAction as A;
    match action {
        A::HeadsetSwitchMode(mode) => mode_prompt!(l, "confirm-headset-switch-mode", mode),
        A::HeadsetPairing => prompt!(l, "confirm-headset-pairing"),
        A::CoordinatedPairing => prompt!(l, "confirm-coordinated-pairing"),
        A::HeadsetClearBt | A::DongleRemoteClearBt => prompt!(l, "confirm-clear-bt"),
        A::HeadsetFactoryReset => prompt!(l, "confirm-headset-factory-reset"),
        A::HeadsetEnterUboot => prompt!(l, "confirm-headset-enter-uboot"),
        A::DonglePairing => prompt!(l, "confirm-dongle-pairing"),
        A::DongleResetRecord => prompt!(l, "confirm-dongle-reset"),
        A::DongleEnterUboot => prompt!(l, "confirm-dongle-enter-uboot"),
        A::DongleRemoteSwitchMode(mode) => mode_prompt!(l, "confirm-remote-switch-mode", mode),
        A::BtSwitchTo24g => prompt!(l, "confirm-bt-switch-24g"),
        A::BtDongleBinding => prompt!(l, "confirm-bt-dongle-binding"),
        A::BtCoordinatedBinding => prompt!(l, "confirm-bt-coordinated-binding"),
        A::BtRepair => prompt!(l, "confirm-bt-repair"),
        A::BtDisconnect => prompt!(l, "confirm-bt-disconnect"),
        A::BtFactoryReset => prompt!(l, "confirm-bt-factory-reset"),
        A::BtPowerOff => prompt!(l, "confirm-bt-power-off"),
        A::StartUfwFlash => {
            let firmware = &state.firmware;
            let route = match state.uboot_target() {
                Some(_) => fl!(l, "confirm-flash-route-uboot"),
                None => fl!(
                    l,
                    "confirm-flash-route-enter",
                    kind = flash_source_kind(firmware.target).localize(l)
                ),
            };
            let size = firmware.ufw.payload_bytes().map_or_else(
                || PLACEHOLDER.to_owned(),
                |bytes| firmware_size_text(l, bytes),
            );
            ConfirmText {
                title: fl!(l, "confirm-start-flash"),
                description: fl!(
                    l,
                    "confirm-start-flash",
                    "description",
                    source = firmware.source().localize(l),
                    size = size,
                    route = route
                ),
                warning: fl!(l, "confirm-start-flash", "warning"),
            }
        }
    }
}
