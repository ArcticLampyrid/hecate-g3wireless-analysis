//! Immutable application state and its projection into the Slint window.
//!
//! Every transition takes a state by reference and returns a new one; the
//! controller owns the only mutable cell. [`project`] writes the fields that
//! differ from the previously projected state, so status updates never
//! overwrite unsaved edits in unrelated widgets.
//!
//! The state holds typed values only ([`crate::message`] events, enums and
//! raw device data). Text is produced by [`crate::i18n`] during projection,
//! in the locale the state selects, so a language change re-projects every
//! text property.

use std::path::PathBuf;
use std::sync::Arc;

use i18n_embed::fluent::FluentLanguageLoader;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::bluetooth::{
    CustomEqBand, CustomEqRecord, CustomEqSettings, EqGain, EqPreset, EQ_DEFAULT_Q,
};
use crate::common::PromptVolume;
use crate::controller::ConfirmAction;
use crate::hid::{self, AutoOffTimer};
use crate::i18n::{self, LanguagePreference, Locale, Localize};
use crate::jieli::plan::FlashPhase;
use crate::linux_quirk;
use crate::message::{InputError, PreconditionError, QuirkNotice, StatusMessage, UiError};
use crate::{
    AppWindow, BluetoothBridge, EqBandItem, FirmwareBridge, HeadsetBridge, QuirkBridge,
    DongleBridge, ShellBridge, SidebarDeviceItem, UiDeviceKind, UiFirmwareTarget, UiTone,
};

/// Shown for a value that has not been read (or does not apply right now).
/// Language-neutral, so it is not a catalog entry.
pub const PLACEHOLDER: &str = "—";

// ---------------------------------------------------------------------------
// Tones and status line
// ---------------------------------------------------------------------------

/// Badge tone of the status bar and the device status cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Neutral,
    Success,
    Warning,
    Danger,
    Info,
}

impl Tone {
    /// The Slint tone. `FluentBanner` renders `Neutral` as `Info`.
    pub const fn ui(self) -> UiTone {
        match self {
            Self::Neutral => UiTone::Neutral,
            Self::Success => UiTone::Success,
            Self::Warning => UiTone::Warning,
            Self::Danger => UiTone::Danger,
            Self::Info => UiTone::Info,
        }
    }
}

/// The status bar: the latest event; its tone follows from the event.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusLine {
    pub message: StatusMessage,
}

impl StatusLine {
    pub fn new(message: impl Into<StatusMessage>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn tone(&self) -> Tone {
        self.message.tone()
    }
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

/// Personality a sidebar entry represents. One physical headset can appear
/// under several kinds at once (for example USB and Bluetooth).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceKind {
    UsbHeadset,
    UsbDongle,
    Bluetooth,
    Uboot,
}

impl DeviceKind {
    pub const ALL: [Self; 4] = [
        Self::UsbHeadset,
        Self::UsbDongle,
        Self::Bluetooth,
        Self::Uboot,
    ];

    pub const fn ui(self) -> UiDeviceKind {
        match self {
            Self::UsbHeadset => UiDeviceKind::UsbHeadset,
            Self::UsbDongle => UiDeviceKind::UsbDongle,
            Self::Bluetooth => UiDeviceKind::Bluetooth,
            Self::Uboot => UiDeviceKind::Uboot,
        }
    }

    const fn id_prefix(self) -> &'static str {
        match self {
            Self::UsbHeadset => "usb-headset",
            Self::UsbDongle => "usb-dongle",
            Self::Bluetooth => "bt",
            Self::Uboot => "uboot",
        }
    }
}

/// Connection state of a sidebar entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatus {
    Connected,
    /// Enumerated without its vendor HID collection.
    NeedsQuirk,
    /// A paired Bluetooth peer the host reports as disconnected.
    PairedDisconnected,
    /// A BLE advertiser that can be connected on demand.
    Connectable,
    /// A UBOOT target waiting for an image.
    AwaitingFlash,
    NoResponse,
    /// The link was dropped by a command.
    Disconnected,
    /// Dongle entries: state of the RF link to the headset.
    HeadsetConnected,
    HeadsetDisconnected,
    HeadsetUnknown,
}

impl DeviceStatus {
    pub const fn tone(self) -> Tone {
        match self {
            Self::Connected | Self::Connectable | Self::HeadsetConnected => Tone::Success,
            Self::HeadsetDisconnected => Tone::Neutral,
            Self::NeedsQuirk
            | Self::PairedDisconnected
            | Self::AwaitingFlash
            | Self::NoResponse
            | Self::Disconnected
            | Self::HeadsetUnknown => Tone::Warning,
        }
    }
}

/// Bluetooth link flavour of a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BtLinkKind {
    Rfcomm,
    Ble,
}

impl BtLinkKind {
    /// Technical identity for diagnostics (CLI listing).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rfcomm => "RFCOMM",
            Self::Ble => "BLE",
        }
    }
}

/// How the backend reaches a sidebar entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceLocator {
    Hid { serial: Option<String> },
    Bluetooth { address: String, link: BtLinkKind },
    Uboot { path: PathBuf },
}

/// One sidebar entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedDevice {
    pub id: String,
    pub kind: DeviceKind,
    /// Name the device reports (Bluetooth peers); `None` shows the product
    /// name of `kind`.
    pub name: Option<String>,
    /// Technical identity (VID:PID or Bluetooth link) for diagnostics; the
    /// window never shows it.
    pub sub_tag: String,
    /// USB serial, Bluetooth address or UBOOT node; `None` for a USB device
    /// without a serial number.
    pub identity: Option<String>,
    pub status: DeviceStatus,
    pub battery_percent: Option<u8>,
    pub firmware_version: Option<String>,
    pub locator: DeviceLocator,
    /// Vendor HID descriptor verified (USB entries only).
    pub descriptor_ok: bool,
    /// The host reports a live link (false for a paired, disconnected
    /// Bluetooth peer); scans only auto-read online entries.
    pub online: bool,
}

/// ID key of a USB entry without a serial number.
const NO_SERIAL_KEY: &str = "no-serial";

impl ConnectedDevice {
    fn base(
        kind: DeviceKind,
        identity: Option<&str>,
        sub_tag: &str,
        locator: DeviceLocator,
        status: DeviceStatus,
    ) -> Self {
        Self {
            id: format!("{}:{}", kind.id_prefix(), identity.unwrap_or(NO_SERIAL_KEY)),
            kind,
            name: None,
            sub_tag: sub_tag.to_owned(),
            identity: identity.map(str::to_owned),
            status,
            battery_percent: None,
            firmware_version: None,
            locator,
            descriptor_ok: true,
            online: true,
        }
    }

    fn usb(kind: DeviceKind, sub_tag: &str, serial: Option<&str>, descriptor_ok: bool) -> Self {
        Self {
            descriptor_ok,
            ..Self::base(
                kind,
                serial,
                sub_tag,
                DeviceLocator::Hid {
                    serial: serial.map(str::to_owned),
                },
                if descriptor_ok {
                    DeviceStatus::Connected
                } else {
                    DeviceStatus::NeedsQuirk
                },
            )
        }
    }

    pub fn usb_headset(serial: Option<&str>, descriptor_ok: bool) -> Self {
        Self::usb(DeviceKind::UsbHeadset, "35BB:A21F", serial, descriptor_ok)
    }

    pub fn usb_dongle(serial: Option<&str>, descriptor_ok: bool) -> Self {
        Self::usb(DeviceKind::UsbDongle, "35BB:A220", serial, descriptor_ok)
    }

    pub fn bluetooth(address: &str, name: Option<&str>, link: BtLinkKind, connected: bool) -> Self {
        Self {
            name: name.filter(|name| !name.is_empty()).map(str::to_owned),
            online: connected,
            ..Self::base(
                DeviceKind::Bluetooth,
                Some(address),
                link.label(),
                DeviceLocator::Bluetooth {
                    address: address.to_owned(),
                    link,
                },
                if connected {
                    DeviceStatus::Connected
                } else {
                    DeviceStatus::PairedDisconnected
                },
            )
        }
    }

    pub fn uboot(path: PathBuf, product: &str) -> Self {
        let key = path.display().to_string();
        Self::base(
            DeviceKind::Uboot,
            Some(&key),
            &format!("4C4A:3442 {}", product.trim()),
            DeviceLocator::Uboot { path },
            DeviceStatus::AwaitingFlash,
        )
    }

    pub fn with_status(&self, status: DeviceStatus) -> Self {
        Self {
            status,
            ..self.clone()
        }
    }

    pub fn with_telemetry(&self, battery: Option<u8>, firmware: Option<String>) -> Self {
        Self {
            battery_percent: battery.or(self.battery_percent),
            firmware_version: firmware.or_else(|| self.firmware_version.clone()),
            ..self.clone()
        }
    }

    pub fn tone(&self) -> Tone {
        self.status.tone()
    }

    pub fn to_sidebar_item(&self, l: &FluentLanguageLoader) -> SidebarDeviceItem {
        SidebarDeviceItem {
            id: self.id.as_str().into(),
            name: i18n::device_name(l, self).into(),
            device_kind: self.kind.ui(),
            transport_tag: self.kind.localize(l).into(),
            identity_text: i18n::device_identity(l, self).into(),
            title: i18n::device_title(l, self).into(),
        }
    }
}

// ---------------------------------------------------------------------------
// HID sessions
// ---------------------------------------------------------------------------

/// Prompt-tone trigger of HID command `06` (values 2 and 3 on the wire, which
/// the views also use). `06 02` / `06 03` play the prompt and set the reported
/// gaming flag (`06 03` refuses Bluetooth EQ selection); neither loads a graph
/// table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundProfile {
    Balanced,
    Fps,
}

impl SoundProfile {
    pub fn from_ui(value: i32) -> Option<Self> {
        match value {
            2 => Some(Self::Balanced),
            3 => Some(Self::Fps),
            _ => None,
        }
    }
}

/// Write-only audio settings of the HID main channel that the views keep a
/// position for. HID has no getter, so this is the value last confirmed by an
/// acknowledgement (`None` until one arrives). Prompt-tone triggers, the
/// onboard sound selectors and auto-off are plain commands without any remembered state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HidAudioSettings {
    pub prompt_volume: Option<u8>,
}

impl HidAudioSettings {
    /// Slider position before any acknowledgement.
    pub const DEFAULT_PROMPT_VOLUME: u8 = 10;

    pub fn prompt_volume_or_default(self) -> u8 {
        self.prompt_volume.unwrap_or(Self::DEFAULT_PROMPT_VOLUME)
    }
}

/// The USB headset workspace. Its connection state is the sidebar entry's
/// status, not a field of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadsetSessionState {
    pub serial: String,
    pub firmware: String,
    pub battery_percent: Option<u8>,
    pub mac: String,
    pub vendor_descriptor_ok: bool,
    pub audio: HidAudioSettings,
}

impl Default for HeadsetSessionState {
    fn default() -> Self {
        Self {
            serial: PLACEHOLDER.to_owned(),
            firmware: PLACEHOLDER.to_owned(),
            battery_percent: None,
            mac: PLACEHOLDER.to_owned(),
            vendor_descriptor_ok: true,
            audio: HidAudioSettings::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DongleSessionState {
    pub serial: String,
    pub firmware: String,
    /// MAC of the RF-linked headset; [`PLACEHOLDER`] while unlinked.
    pub paired_mac: String,
    pub rf_linked: bool,
    pub vendor_descriptor_ok: bool,
    pub linked_headset_firmware: String,
    pub linked_headset_battery: Option<u8>,
    pub remote: HidAudioSettings,
}

impl Default for DongleSessionState {
    fn default() -> Self {
        Self {
            serial: PLACEHOLDER.to_owned(),
            firmware: PLACEHOLDER.to_owned(),
            paired_mac: PLACEHOLDER.to_owned(),
            rf_linked: false,
            vendor_descriptor_ok: true,
            linked_headset_firmware: PLACEHOLDER.to_owned(),
            linked_headset_battery: None,
            remote: HidAudioSettings::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Bluetooth session
// ---------------------------------------------------------------------------

/// One custom-EQ band as the editor sees it: wire gain in dB and raw Q byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EqBand {
    pub band: CustomEqBand,
    pub gain_db: i16,
    pub q: u8,
}

impl EqBand {
    pub const GAIN_LIMIT_DB: i16 = 6;

    pub fn from_record(record: &CustomEqRecord) -> Self {
        Self {
            band: record.band,
            gain_db: record.gain.db(),
            q: record.q,
        }
    }

    fn to_item(self, l: &FluentLanguageLoader) -> EqBandItem {
        EqBandItem {
            freq_hz: i32::from(self.band.frequency_hz()),
            label: self.band.localize(l).into(),
            gain_db: i32::from(self.gain_db),
            q_factor: i32::from(self.q),
            gain_text: i18n::eq_gain_text(l, self.gain_db).into(),
            q_text: i18n::eq_q_text(l, self.q).into(),
        }
    }
}

pub fn baseline_eq_bands() -> Vec<EqBand> {
    eq_bands_from_settings(&CustomEqSettings::baseline())
}

pub fn eq_bands_from_settings(settings: &CustomEqSettings) -> Vec<EqBand> {
    settings.records.iter().map(EqBand::from_record).collect()
}

/// Build the `46` bulk request from edited bands, keeping a read-back suffix.
pub fn eq_settings_from_bands(
    bands: &[EqBand],
    previous: Option<&CustomEqSettings>,
) -> Result<CustomEqSettings, InputError> {
    let base = previous.cloned().unwrap_or_default();
    bands.iter().try_fold(base, |settings, band| {
        let gain = EqGain::from_db(band.gain_db)
            .map_err(|_| InputError::EqGainOutOfRange(band.gain_db))?;
        let mut next = settings.with_band_gain(band.band, gain);
        next.records[band.band.index() as usize].q = band.q;
        Ok(next)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothSessionState {
    pub connected: bool,
    pub mac: String,
    pub link: BtLinkKind,
    pub firmware: String,
    pub battery_percent: Option<u8>,
    /// Name read back from the headset; `None` until a read answers.
    pub device_name: Option<String>,
    pub scene_mode: u8,
    pub eq_preset: u8,
    pub eq_bands: Vec<EqBand>,
    /// Last read-back custom EQ, kept so a bulk write preserves its suffix.
    pub eq_readback: Option<CustomEqSettings>,
    pub prompt_volume: u8,
    pub shutdown_minutes: u16,
}

impl Default for BluetoothSessionState {
    fn default() -> Self {
        Self {
            connected: false,
            mac: PLACEHOLDER.to_owned(),
            link: BtLinkKind::Rfcomm,
            firmware: PLACEHOLDER.to_owned(),
            battery_percent: None,
            device_name: None,
            scene_mode: 0,
            eq_preset: 0,
            eq_bands: baseline_eq_bands(),
            eq_readback: None,
            prompt_volume: 10,
            shutdown_minutes: 0,
        }
    }
}

impl BluetoothSessionState {
    /// Does the headset still need the edited curve: the bands differ from
    /// the last readback (or none was read), or the custom preset is not the
    /// active one.
    pub fn eq_needs_apply(&self) -> bool {
        self.eq_preset != EqPreset::Custom.byte()
            || self
                .eq_readback
                .as_ref()
                .is_none_or(|readback| eq_bands_from_settings(readback) != self.eq_bands)
    }

    /// Pure band edit; the apply that follows sends it.
    pub fn with_band_edit(&self, index: usize, gain_db: i16, q: u8) -> Self {
        let eq_bands = self
            .eq_bands
            .iter()
            .enumerate()
            .map(|(i, band)| {
                if i == index {
                    EqBand {
                        gain_db: gain_db.clamp(-EqBand::GAIN_LIMIT_DB, EqBand::GAIN_LIMIT_DB),
                        q,
                        ..*band
                    }
                } else {
                    *band
                }
            })
            .collect();
        Self {
            eq_bands,
            ..self.clone()
        }
    }
}

// ---------------------------------------------------------------------------
// Firmware session
// ---------------------------------------------------------------------------

/// The G3 device a firmware package is meant for. This is HECATE product
/// policy; the generic flasher selects the loader family from the live target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirmwareTarget {
    Headset,
    Dongle,
}

/// The official package embedded for each target.
pub fn bundled_firmware(target: FirmwareTarget) -> &'static [u8] {
    match target {
        FirmwareTarget::Headset => include_bytes!("../resources/firmware/upgrade_device.ufw"),
        FirmwareTarget::Dongle => include_bytes!("../resources/firmware/upgrade_dongle.ufw"),
    }
}

/// The on-disk copy of a bundled package: next to the executable first
/// (release distribution), then the source tree. The embedded bytes from
/// [`bundled_firmware`] remain available when neither path exists.
pub fn default_ufw_path(target: FirmwareTarget) -> Result<PathBuf, String> {
    let relative = PathBuf::from("resources/firmware").join(bundled_file_name(target));
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|parent| parent.join(&relative)))
        .into_iter()
        .chain([PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(&relative)])
        .find(|path| path.is_file())
        .ok_or_else(|| {
            format!(
                "{} not found; embedded bytes remain available",
                relative.display()
            )
        })
}

/// Where the selected `.ufw` comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FirmwareSource {
    Bundled(FirmwareTarget),
    Custom(PathBuf),
}

impl FirmwareSource {
    /// The source the window selects. A custom source never falls back to the
    /// bundled package: an empty path stays an (unset) custom source.
    pub fn resolve(target: FirmwareTarget, use_bundled: bool, custom_path: &str) -> Self {
        if use_bundled {
            Self::Bundled(target)
        } else {
            Self::Custom(PathBuf::from(custom_path.trim()))
        }
    }

    /// A custom source whose path is still empty.
    pub fn is_unset(&self) -> bool {
        matches!(self, Self::Custom(path) if path.as_os_str().is_empty())
    }
}

pub const fn bundled_file_name(target: FirmwareTarget) -> &'static str {
    match target {
        FirmwareTarget::Headset => "upgrade_device.ufw",
        FirmwareTarget::Dongle => "upgrade_dongle.ufw",
    }
}

impl FirmwareTarget {
    pub const fn ui(self) -> UiFirmwareTarget {
        match self {
            Self::Headset => UiFirmwareTarget::Headset,
            Self::Dongle => UiFirmwareTarget::Dongle,
        }
    }
}

impl From<UiFirmwareTarget> for FirmwareTarget {
    fn from(target: UiFirmwareTarget) -> Self {
        match target {
            UiFirmwareTarget::Headset => Self::Headset,
            UiFirmwareTarget::Dongle => Self::Dongle,
        }
    }
}

/// One-line result of a UFW inspection, as the window shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UfwVerdict {
    Pending,
    Unset,
    Unreadable,
    NotAPackage,
    Unusable,
    Passed,
}

/// Why a source produced no inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UfwFailKind {
    /// The file could not be read.
    Unreadable,
    /// The bytes are not a UFW package.
    NotAPackage,
}

/// A RAM loader bundled for a compatible chip family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoaderInfo {
    pub family: String,
    pub bytes: usize,
}

/// One flash image the package can produce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantInfo {
    pub entry: String,
    pub alignment: u32,
    pub size: usize,
}

/// Structured result of an offline UFW inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UfwMetadata {
    pub chip: String,
    pub compatible_families: Vec<String>,
    pub loaders: Vec<LoaderInfo>,
    pub variants: Vec<VariantInfo>,
    pub payload_bytes: usize,
    pub total_entries: usize,
    pub verified_entries: usize,
    pub eoffset: u32,
    /// `params_flash.bin` is present and decoded.
    pub has_flash_params: bool,
    /// Technical reason the image cannot be prepared (English).
    pub preparation_error: Option<String>,
}

impl UfwMetadata {
    /// Usable for flashing: the image prepares and has a variant.
    pub fn valid(&self) -> bool {
        self.preparation_error.is_none() && !self.variants.is_empty()
    }
}

/// Inspection state of the selected source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UfwState {
    Pending,
    /// Custom source without a path.
    Unset,
    Failed {
        kind: UfwFailKind,
        /// Technical reason (English), for diagnostics.
        error: String,
    },
    Inspected(UfwMetadata),
}

impl UfwState {
    pub fn is_valid(&self) -> bool {
        self.metadata().is_some_and(UfwMetadata::valid)
    }

    pub fn metadata(&self) -> Option<&UfwMetadata> {
        match self {
            Self::Inspected(metadata) => Some(metadata),
            _ => None,
        }
    }

    pub fn payload_bytes(&self) -> Option<usize> {
        self.metadata().map(|metadata| metadata.payload_bytes)
    }

    pub fn verdict(&self) -> UfwVerdict {
        match self {
            Self::Pending => UfwVerdict::Pending,
            Self::Unset => UfwVerdict::Unset,
            Self::Failed {
                kind: UfwFailKind::Unreadable,
                ..
            } => UfwVerdict::Unreadable,
            Self::Failed {
                kind: UfwFailKind::NotAPackage,
                ..
            } => UfwVerdict::NotAPackage,
            Self::Inspected(metadata) if metadata.valid() => UfwVerdict::Passed,
            Self::Inspected(_) => UfwVerdict::Unusable,
        }
    }

    /// The state a freshly selected `source` starts in.
    pub fn initial(source: &FirmwareSource) -> Self {
        if source.is_unset() {
            Self::Unset
        } else {
            Self::Pending
        }
    }
}

/// Image bytes approved by the last successful inspection. Flashing programs
/// exactly these bytes, so a later edit of the path, target or file cannot
/// swap the image behind the confirmation.
#[derive(Clone)]
pub struct PinnedFirmware {
    pub source: FirmwareSource,
    pub bytes: Arc<[u8]>,
    pub digest: u64,
}

impl PinnedFirmware {
    pub fn new(source: FirmwareSource, bytes: &[u8]) -> Self {
        Self {
            source,
            digest: firmware_digest(bytes),
            bytes: bytes.into(),
        }
    }

    /// Does `bytes` still equal the pinned image?
    pub fn matches(&self, bytes: &[u8]) -> bool {
        *self.bytes == *bytes
    }
}

impl PartialEq for PinnedFirmware {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.digest == other.digest
            && self.bytes.len() == other.bytes.len()
    }
}

impl Eq for PinnedFirmware {}

impl std::fmt::Debug for PinnedFirmware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PinnedFirmware")
            .field("source", &self.source)
            .field("len", &self.bytes.len())
            .field("digest", &format_args!("{:016x}", self.digest))
            .finish()
    }
}

/// Change-detection digest of an image (not a security hash).
pub fn firmware_digest(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Where a flash run stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashStage {
    Ready,
    /// Accepted; queued on the USB worker.
    Preparing,
    /// Preparing the pinned image for programming.
    PreparingImage,
    /// The device of this kind was sent the UBOOT handoff.
    EnteringUboot(DeviceKind),
    WaitingForUboot,
    ConnectingUboot,
    Phase {
        phase: FlashPhase,
        completed: usize,
        total: usize,
    },
    Completed,
    Failed(UiError),
}

/// One line of the flash log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashLogEntry {
    Started(FirmwareSource),
    Validated {
        source: FirmwareSource,
        verdict: UfwVerdict,
    },
    Stage(FlashStage),
    Phase(FlashPhase),
    Completed {
        image_bytes: usize,
        verified: bool,
    },
    Failed(UiError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareSessionState {
    pub target: FirmwareTarget,
    pub use_bundled: bool,
    pub custom_path: String,
    /// Inspection of the selected source.
    pub ufw: UfwState,
    /// Image approved by `ufw`; `None` while unapproved.
    pub inspected: Option<PinnedFirmware>,
    pub flashing: bool,
    pub progress_percent: u8,
    pub stage: FlashStage,
    pub log: Vec<FlashLogEntry>,
}

impl FirmwareSessionState {
    pub const LOG_LIMIT: usize = 200;

    pub fn source(&self) -> FirmwareSource {
        FirmwareSource::resolve(self.target, self.use_bundled, &self.custom_path)
    }

    /// The approved image when it still belongs to the selected source.
    pub fn approved(&self) -> Option<&PinnedFirmware> {
        self.inspected
            .as_ref()
            .filter(|pinned| self.ufw.is_valid() && pinned.source == self.source())
    }

    /// Change the selected source fields, dropping any approval that no longer
    /// matches them.
    pub fn with_source(
        &self,
        target: FirmwareTarget,
        use_bundled: bool,
        custom_path: String,
    ) -> Self {
        let next = Self {
            target,
            use_bundled,
            custom_path,
            ..self.clone()
        };
        if next.source() == self.source() {
            next
        } else {
            Self {
                ufw: UfwState::initial(&next.source()),
                inspected: None,
                ..next
            }
        }
    }

    pub fn with_log(&self, entry: FlashLogEntry) -> Self {
        let mut log = self.log.clone();
        log.push(entry);
        let excess = log.len().saturating_sub(Self::LOG_LIMIT);
        log.drain(..excess);
        Self {
            log,
            ..self.clone()
        }
    }
}

impl Default for FirmwareSessionState {
    fn default() -> Self {
        Self {
            target: FirmwareTarget::Headset,
            use_bundled: true,
            custom_path: String::new(),
            ufw: UfwState::Pending,
            inspected: None,
            flashing: false,
            progress_percent: 0,
            stage: FlashStage::Ready,
            log: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Linux quirk session
// ---------------------------------------------------------------------------

/// An attached `35bb:*` device as the quirk panel lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuirkPortItem {
    pub role: hid::DeviceRole,
    /// USB port path (`3-1`).
    pub sysfs_name: String,
    /// Enumerated without its vendor descriptor.
    pub restricted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxQuirkSessionState {
    pub platform_supported: bool,
    pub scanned: bool,
    pub headset_quirk: bool,
    pub dongle_quirk: bool,
    pub ports: Vec<QuirkPortItem>,
    /// Attached UBOOT nodes: they need no quirk, but the panel names them so
    /// an empty `35bb:*` list is not read as "nothing plugged in".
    pub uboot_paths: Vec<PathBuf>,
    pub descriptors_ok: bool,
    /// `usbcore` built into the kernel (`Some(true)`) or a module; decides
    /// which persistent form of the parameter applies.
    pub usbcore_builtin: Option<bool>,
    /// Outcome of the last quirk action.
    pub last_result: Option<QuirkNotice>,
}

impl Default for LinuxQuirkSessionState {
    fn default() -> Self {
        Self {
            platform_supported: cfg!(target_os = "linux"),
            scanned: false,
            headset_quirk: false,
            dongle_quirk: false,
            ports: Vec::new(),
            uboot_paths: Vec::new(),
            descriptors_ok: true,
            usbcore_builtin: None,
            last_result: None,
        }
    }
}

impl LinuxQuirkSessionState {
    /// Banner-free state: not Linux, not yet scanned, or quirks and
    /// descriptors both healthy.
    pub fn healthy(&self) -> bool {
        !self.platform_supported
            || !self.scanned
            || (self.headset_quirk && self.dongle_quirk && self.descriptors_ok)
    }

    pub fn last_result_tone(&self) -> Tone {
        self.last_result
            .as_ref()
            .map_or(Tone::Neutral, QuirkNotice::tone)
    }
}

// ---------------------------------------------------------------------------
// Activity and exclusive hardware operations
// ---------------------------------------------------------------------------

/// A hardware operation that must not overlap any other one: it re-enumerates
/// a device, programs flash or drops a control link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclusiveOp {
    /// UFW programming, including its `03` UBOOT handoff.
    Flash,
    /// `03` sent outside a flash; waiting for 4C4A:3442.
    UbootHandoff,
    /// usbcore quirk write and hub port power cycle.
    QuirkReset,
    /// Mode switch, pairing or reset over HID.
    HidCommand,
    /// Pairing, mode switch, reset or power-off over Bluetooth.
    BtCommand,
    /// Dongle pairing followed by the Bluetooth bind command.
    CoordinatedBinding,
}

impl ExclusiveOp {
    /// Ordinary USB reads and settings are refused while this runs.
    pub const fn blocks_usb(self) -> bool {
        matches!(self, Self::Flash | Self::UbootHandoff | Self::QuirkReset)
    }

    /// Closing the window would interrupt a device transition.
    pub const fn protects_window(self) -> bool {
        matches!(self, Self::Flash | Self::UbootHandoff | Self::QuirkReset)
    }
}

/// Work in flight. Counters cover queued and running worker jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BusyState {
    pub usb_jobs: u32,
    pub bt_jobs: u32,
    /// A privileged Linux quirk helper is running.
    pub quirk: bool,
    pub exclusive: Option<ExclusiveOp>,
}

/// Groups of two-way-bound window properties. A completed or rejected
/// operation forces its group back to the state value even when the state did
/// not change, undoing optimistic widget edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sections(u16);

impl Sections {
    pub const NONE: Self = Self(0);
    pub const HEADSET_AUDIO: Self = Self(1 << 0);
    pub const REMOTE_AUDIO: Self = Self(1 << 2);
    pub const BT_SETTINGS: Self = Self(1 << 3);
    pub const BT_NAME: Self = Self(1 << 4);
    pub const BT_EQ: Self = Self(1 << 5);
    pub const FIRMWARE_SOURCE: Self = Self(1 << 6);
    pub const NAVIGATION: Self = Self(1 << 7);
    pub const LANGUAGE: Self = Self(1 << 8);
    pub const BLUETOOTH: Self = Self(Self::BT_SETTINGS.0 | Self::BT_NAME.0 | Self::BT_EQ.0);
    pub const ALL: Self = Self(u16::MAX);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for Sections {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        self.union(other)
    }
}

/// Whether a UBOOT target is ready for flashing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UbootReadiness {
    Missing,
    Ready,
    /// Several targets and none selected.
    Ambiguous(usize),
}

// ---------------------------------------------------------------------------
// Application state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppState {
    pub devices: Vec<ConnectedDevice>,
    pub selected_id: Option<String>,
    pub status: StatusLine,
    pub headset: HeadsetSessionState,
    pub dongle: DongleSessionState,
    pub bluetooth: BluetoothSessionState,
    pub firmware: FirmwareSessionState,
    pub linux_quirk: LinuxQuirkSessionState,
    pub busy: BusyState,
    /// The language chosen in the window.
    pub language: LanguagePreference,
    /// The locale the operating system resolved to at startup.
    pub system_locale: Locale,
    /// The operation the confirmation dialog describes.
    pub confirm: Option<ConfirmAction>,
}

impl AppState {
    /// The locale every text is rendered in.
    pub fn locale(&self) -> Locale {
        self.language.resolve(self.system_locale)
    }

    pub fn with_language(&self, language: LanguagePreference) -> Self {
        Self {
            language,
            ..self.clone()
        }
    }

    pub fn with_confirm(&self, confirm: Option<ConfirmAction>) -> Self {
        Self {
            confirm,
            ..self.clone()
        }
    }

    pub fn usb_busy(&self) -> bool {
        self.busy.usb_jobs > 0 || self.busy.exclusive.is_some_and(ExclusiveOp::blocks_usb)
    }

    pub fn bt_busy(&self) -> bool {
        self.busy.bt_jobs > 0
    }

    pub fn quirk_busy(&self) -> bool {
        self.busy.quirk
    }

    pub fn with_busy(&self, busy: BusyState) -> Self {
        Self {
            busy,
            ..self.clone()
        }
    }

    /// Claim the exclusive slot, or explain which operation holds it.
    pub fn try_begin_exclusive(&self, op: ExclusiveOp) -> Result<Self, PreconditionError> {
        match self.busy.exclusive {
            Some(active) => Err(PreconditionError::ExclusiveBusy {
                active,
                requested: op,
            }),
            None if self.busy.quirk && op != ExclusiveOp::QuirkReset => {
                Err(PreconditionError::QuirkBusy(Some(op)))
            }
            None => Ok(self.with_busy(BusyState {
                exclusive: Some(op),
                ..self.busy
            })),
        }
    }

    /// Release the slot if `op` still holds it.
    pub fn end_exclusive(&self, op: ExclusiveOp) -> Self {
        if self.busy.exclusive == Some(op) {
            self.with_busy(BusyState {
                exclusive: None,
                ..self.busy
            })
        } else {
            self.clone()
        }
    }

    /// The device transition that keeps the window open.
    pub fn close_blocker(&self) -> Option<ExclusiveOp> {
        match self.busy.exclusive {
            Some(op) if op.protects_window() => Some(op),
            _ if self.firmware.flashing => Some(ExclusiveOp::Flash),
            _ => None,
        }
    }

    pub fn with_status(&self, message: impl Into<StatusMessage>) -> Self {
        Self {
            status: StatusLine::new(message),
            ..self.clone()
        }
    }

    /// Replace every entry whose kind is in `kinds`, keep the rest, sort by
    /// kind and keep the selection when its entry survives.
    pub fn with_devices_of(&self, kinds: &[DeviceKind], fresh: Vec<ConnectedDevice>) -> Self {
        let mut devices: Vec<ConnectedDevice> = self
            .devices
            .iter()
            .filter(|device| !kinds.contains(&device.kind))
            .cloned()
            .chain(fresh.into_iter().map(|device| self.carry_telemetry(device)))
            .collect();
        devices.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.id.cmp(&b.id)));
        devices.dedup_by(|a, b| a.id == b.id);
        let selected_id = self
            .selected_id
            .clone()
            .filter(|id| devices.iter().any(|device| &device.id == id))
            .or_else(|| devices.first().map(|device| device.id.clone()));
        Self {
            devices,
            selected_id,
            ..self.clone()
        }
    }

    /// Keep battery and firmware that an earlier readback attached.
    fn carry_telemetry(&self, fresh: ConnectedDevice) -> ConnectedDevice {
        match self.devices.iter().find(|device| device.id == fresh.id) {
            Some(old) => fresh.with_telemetry(old.battery_percent, old.firmware_version.clone()),
            None => fresh,
        }
    }

    pub fn with_selected(&self, id: &str) -> Self {
        Self {
            selected_id: self
                .devices
                .iter()
                .any(|device| device.id == id)
                .then(|| id.to_owned())
                .or_else(|| self.selected_id.clone()),
            ..self.clone()
        }
    }

    /// Apply `f` to the entry with `id`.
    pub fn map_device_by_id(
        &self,
        id: &str,
        f: impl Fn(&ConnectedDevice) -> ConnectedDevice,
    ) -> Self {
        Self {
            devices: self
                .devices
                .iter()
                .map(|device| {
                    if device.id == id {
                        f(device)
                    } else {
                        device.clone()
                    }
                })
                .collect(),
            ..self.clone()
        }
    }

    /// Apply `f` to the queried entry: `id` when an operation targeted one,
    /// else the first entry of `kind`.
    pub fn map_device_target(
        &self,
        id: Option<&str>,
        kind: DeviceKind,
        f: impl Fn(&ConnectedDevice) -> ConnectedDevice,
    ) -> Self {
        match id {
            Some(id) => self.map_device_by_id(id, f),
            None => self.map_device(kind, f),
        }
    }

    /// The entry an operation on `kind` addresses: the selected entry of that
    /// kind, else the first one.
    pub fn target_of(&self, kind: DeviceKind) -> Option<&ConnectedDevice> {
        self.selected()
            .filter(|device| device.kind == kind)
            .or_else(|| self.first_of(kind))
    }

    /// Apply `f` to the first entry of `kind`.
    pub fn map_device(
        &self,
        kind: DeviceKind,
        f: impl Fn(&ConnectedDevice) -> ConnectedDevice,
    ) -> Self {
        let mut done = false;
        let devices = self
            .devices
            .iter()
            .map(|device| {
                if !done && device.kind == kind {
                    done = true;
                    f(device)
                } else {
                    device.clone()
                }
            })
            .collect();
        Self {
            devices,
            ..self.clone()
        }
    }

    pub fn selected(&self) -> Option<&ConnectedDevice> {
        let id = self.selected_id.as_deref()?;
        self.devices.iter().find(|device| device.id == id)
    }

    pub fn selected_index(&self) -> i32 {
        self.selected()
            .and_then(|selected| {
                self.devices
                    .iter()
                    .position(|device| device.id == selected.id)
            })
            .map_or(0, |index| index as i32)
    }

    pub fn first_of(&self, kind: DeviceKind) -> Option<&ConnectedDevice> {
        self.devices.iter().find(|device| device.kind == kind)
    }

    pub fn has(&self, kind: DeviceKind) -> bool {
        self.first_of(kind).is_some()
    }

    /// Preferred UBOOT target: the selected UBOOT entry, else the only one.
    pub fn uboot_target(&self) -> Option<&ConnectedDevice> {
        match self.selected() {
            Some(device) if device.kind == DeviceKind::Uboot => Some(device),
            _ => {
                let mut uboot = self.devices.iter().filter(|d| d.kind == DeviceKind::Uboot);
                match (uboot.next(), uboot.next()) {
                    (Some(only), None) => Some(only),
                    _ => None,
                }
            }
        }
    }

    pub fn uboot_readiness(&self) -> UbootReadiness {
        let count = self
            .devices
            .iter()
            .filter(|d| d.kind == DeviceKind::Uboot)
            .count();
        match (self.uboot_target(), count) {
            (_, 0) => UbootReadiness::Missing,
            (Some(_), _) => UbootReadiness::Ready,
            (None, n) => UbootReadiness::Ambiguous(n),
        }
    }

    pub fn sidebar_items(&self, l: &FluentLanguageLoader) -> Vec<SidebarDeviceItem> {
        self.devices
            .iter()
            .map(|device| device.to_sidebar_item(l))
            .collect()
    }

    pub fn eq_band_items(&self, l: &FluentLanguageLoader) -> Vec<EqBandItem> {
        self.bluetooth
            .eq_bands
            .iter()
            .map(|band| band.to_item(l))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Value helpers shared with the controller
// ---------------------------------------------------------------------------

pub fn clamp_prompt_volume(value: i32) -> PromptVolume {
    PromptVolume::saturating(value)
}

pub fn auto_off_from_ui(minutes: i32) -> Result<AutoOffTimer, InputError> {
    u8::try_from(minutes)
        .ok()
        .and_then(|m| AutoOffTimer::from_minutes(m).ok())
        .ok_or(InputError::UnsupportedAutoOff(minutes))
}

pub fn eq_default_q() -> u8 {
    EQ_DEFAULT_Q
}

// ---------------------------------------------------------------------------
// Projection
// ---------------------------------------------------------------------------

fn text(value: &str) -> SharedString {
    value.into()
}

/// `-1` marks a value that has not been read; the views show [`PLACEHOLDER`].
fn percent(value: Option<u8>) -> i32 {
    value.map_or(-1, i32::from)
}

/// The loader of the state's locale.
fn tr(state: &AppState) -> &'static FluentLanguageLoader {
    i18n::loader(state.locale())
}

/// Write `new` into the window. Only fields that differ from `old` are set;
/// `old == None` writes everything.
pub fn project(ui: &AppWindow, old: Option<&AppState>, new: &AppState) {
    project_with(ui, old, new, Sections::NONE);
}

/// [`project`], additionally rewriting every two-way-bound property in
/// `forced` even when its state value did not change.
pub fn project_with(ui: &AppWindow, old: Option<&AppState>, new: &AppState, forced: Sections) {
    // `sync!(Bridge.setter, get)` writes `get(new)` into the `Bridge` global
    // when it differs from `get(old)`; `sync!(sections => ...)` also writes it
    // whenever one of the two-way-bound `sections` is forced. Text getters
    // render in the state's own locale, so a language change rewrites them.
    macro_rules! sync {
        ($bridge:ident . $setter:ident, $get:expr) => {
            sync!(Sections::NONE => $bridge.$setter, $get)
        };
        ($section:expr => $bridge:ident . $setter:ident, $get:expr) => {{
            let get = $get;
            let value = get(new);
            if forced.intersects($section) || old.is_none_or(|old| get(old) != value) {
                ui.global::<$bridge>().$setter(value.into());
            }
        }};
    }

    // Static window texts follow the locale only.
    let locale_changed = old.is_none_or(|old| old.locale() != new.locale());
    if locale_changed {
        i18n::texts::apply(ui, tr(new));
    }

    // Models update row by row so repeaters keep their widgets alive.
    let languages = i18n::texts::language_options(tr(new));
    if locale_changed {
        if let Some(model) = sync_rows(
            old.is_some()
                .then(|| ui.global::<ShellBridge>().get_language_options()),
            &languages,
        ) {
            ui.global::<ShellBridge>().set_language_options(model);
        }
    }
    let sidebar = new.sidebar_items(tr(new));
    if old.is_none_or(|old| old.sidebar_items(tr(old)) != sidebar) {
        if let Some(model) = sync_rows(
            old.is_some()
                .then(|| ui.global::<ShellBridge>().get_devices()),
            &sidebar,
        ) {
            ui.global::<ShellBridge>().set_devices(model);
        }
    }
    let bands = new.eq_band_items(tr(new));
    if forced.intersects(Sections::BT_EQ)
        || old.is_none_or(|old| old.eq_band_items(tr(old)) != bands)
    {
        if let Some(model) = sync_rows(
            old.is_some()
                .then(|| ui.global::<BluetoothBridge>().get_custom_eq_bands()),
            &bands,
        ) {
            ui.global::<BluetoothBridge>().set_custom_eq_bands(model);
        }
    }

    // Navigation, language and status.
    sync!(Sections::NAVIGATION => ShellBridge.set_selected_device_index,
        |s: &AppState| s.selected_index()
    );
    sync!(Sections::LANGUAGE => ShellBridge.set_language_index,
        |s: &AppState| s.language.index() as i32
    );
    sync!(ShellBridge.set_active_device_kind, |s: &AppState| s
        .selected()
        .map_or(UiDeviceKind::None, |device| device.kind.ui()));
    sync!(ShellBridge.set_is_linux, |s: &AppState| s
        .linux_quirk
        .platform_supported);
    sync!(ShellBridge.set_linux_quirk_ok, |s: &AppState| s
        .linux_quirk
        .healthy());
    sync!(ShellBridge.set_status_message, |s: &AppState| s
        .status
        .message
        .localize(tr(s)));
    sync!(ShellBridge.set_status_tone, |s: &AppState| s
        .status
        .tone()
        .ui());
    sync!(ShellBridge.set_dongle_also_connected, |s: &AppState| s
        .has(DeviceKind::UsbDongle));
    sync!(ShellBridge.set_usb_busy, |s: &AppState| s.usb_busy());
    sync!(ShellBridge.set_bt_busy, |s: &AppState| s.bt_busy());
    sync!(ShellBridge.set_quirk_busy, |s: &AppState| s.quirk_busy());
    sync!(ShellBridge.set_headset_also_connected, |s: &AppState| s
        .has(DeviceKind::UsbHeadset));

    // Confirmation dialog text; the controller opens and closes the dialog.
    let confirm = |s: &AppState| {
        s.confirm
            .map(|action| i18n::confirm_prompt(tr(s), action, s))
            .unwrap_or_default()
    };
    sync!(ShellBridge.set_confirm_action_id, |s: &AppState| text(
        s.confirm.map_or("", ConfirmAction::id)
    ));
    sync!(ShellBridge.set_confirm_title, |s: &AppState| confirm(s)
        .title);
    sync!(ShellBridge.set_confirm_description, |s: &AppState| confirm(
        s
    )
    .description);
    sync!(ShellBridge.set_confirm_warning, |s: &AppState| confirm(s)
        .warning);
    sync!(ShellBridge.set_confirm_danger, |s: &AppState| s
        .confirm
        .is_none_or(ConfirmAction::is_destructive));

    // USB headset.
    sync!(HeadsetBridge.set_usb_serial, |s: &AppState| text(
        &s.headset.serial
    ));
    sync!(HeadsetBridge.set_firmware_version, |s: &AppState| text(
        &s.headset.firmware
    ));
    sync!(HeadsetBridge.set_battery_percent, |s: &AppState| percent(
        s.headset.battery_percent
    ));
    sync!(HeadsetBridge.set_battery_text, |s: &AppState| {
        i18n::battery_text(tr(s), s.headset.battery_percent)
    });
    sync!(HeadsetBridge.set_mac_address, |s: &AppState| text(
        &s.headset.mac
    ));
    sync!(HeadsetBridge.set_status_text, |s: &AppState| s
        .target_of(DeviceKind::UsbHeadset)
        .map_or_else(
            || PLACEHOLDER.to_owned(),
            |device| device.status.localize(tr(s))
        ));
    sync!(HeadsetBridge.set_status_tone, |s: &AppState| s
        .target_of(DeviceKind::UsbHeadset)
        .map_or(UiTone::Neutral, |device| device.tone().ui()));
    sync!(HeadsetBridge.set_vendor_descriptor_ok, |s: &AppState| s
        .headset
        .vendor_descriptor_ok);
    sync!(Sections::HEADSET_AUDIO => HeadsetBridge.set_prompt_volume,
        |s: &AppState| i32::from(s.headset.audio.prompt_volume_or_default())
    );

    // USB dongle.
    sync!(DongleBridge.set_serial, |s: &AppState| text(
        &s.dongle.serial
    ));
    sync!(DongleBridge.set_firmware_version, |s: &AppState| text(
        &s.dongle.firmware
    ));
    sync!(DongleBridge.set_paired_headset_mac, |s: &AppState| text(
        &s.dongle.paired_mac
    ));
    sync!(DongleBridge.set_rf_linked, |s: &AppState| s
        .dongle
        .rf_linked);
    sync!(DongleBridge.set_vendor_descriptor_ok, |s: &AppState| s
        .dongle
        .vendor_descriptor_ok);
    sync!(DongleBridge.set_linked_headset_fw, |s: &AppState| text(
        &s.dongle.linked_headset_firmware
    ));
    sync!(DongleBridge.set_linked_headset_battery, |s: &AppState| {
        percent(s.dongle.linked_headset_battery)
    });
    sync!(
        DongleBridge.set_linked_headset_battery_text,
        |s: &AppState| {
            i18n::battery_text(
                tr(s),
                s.dongle
                    .linked_headset_battery
                    .filter(|_| s.dongle.rf_linked),
            )
        }
    );
    sync!(Sections::REMOTE_AUDIO => DongleBridge.set_remote_prompt_volume,
        |s: &AppState| i32::from(s.dongle.remote.prompt_volume_or_default())
    );

    // Bluetooth.
    sync!(BluetoothBridge.set_connected, |s: &AppState| s
        .bluetooth
        .connected);
    sync!(BluetoothBridge.set_mac, |s: &AppState| text(
        &s.bluetooth.mac
    ));
    sync!(BluetoothBridge.set_firmware, |s: &AppState| text(
        &s.bluetooth.firmware
    ));
    sync!(BluetoothBridge.set_battery, |s: &AppState| percent(
        s.bluetooth.battery_percent
    ));
    sync!(BluetoothBridge.set_battery_text, |s: &AppState| {
        i18n::battery_text(tr(s), s.bluetooth.battery_percent)
    });
    sync!(Sections::BT_NAME => BluetoothBridge.set_device_name, |s: &AppState| text(
        s.bluetooth.device_name.as_deref().unwrap_or_default()
    ));
    sync!(Sections::BT_SETTINGS => BluetoothBridge.set_scene_mode, |s: &AppState| {
        i32::from(s.bluetooth.scene_mode)
    });
    sync!(Sections::BT_SETTINGS => BluetoothBridge.set_eq_preset, |s: &AppState| {
        i32::from(s.bluetooth.eq_preset)
    });
    sync!(Sections::BT_SETTINGS => BluetoothBridge.set_prompt_volume,
        |s: &AppState| i32::from(s.bluetooth.prompt_volume)
    );
    sync!(Sections::BT_SETTINGS => BluetoothBridge.set_shutdown_timer_minutes,
        |s: &AppState| i32::from(s.bluetooth.shutdown_minutes)
    );

    // Firmware.
    sync!(Sections::FIRMWARE_SOURCE => FirmwareBridge.set_target,
        |s: &AppState| s.firmware.target.ui()
    );
    sync!(Sections::FIRMWARE_SOURCE => FirmwareBridge.set_use_bundled_firmware,
        |s: &AppState| s.firmware.use_bundled
    );
    sync!(Sections::FIRMWARE_SOURCE => FirmwareBridge.set_custom_ufw_path,
        |s: &AppState| text(&s.firmware.custom_path)
    );
    sync!(FirmwareBridge.set_ufw_valid, |s: &AppState| s
        .firmware
        .ufw
        .is_valid());
    sync!(FirmwareBridge.set_ufw_summary_title, |s: &AppState| s
        .firmware
        .source()
        .localize(tr(s)));
    sync!(FirmwareBridge.set_ufw_payload_size, |s: &AppState| s
        .firmware
        .ufw
        .payload_bytes()
        .map_or_else(
            || PLACEHOLDER.to_owned(),
            |bytes| i18n::firmware_size_text(tr(s), bytes)
        ));
    sync!(FirmwareBridge.set_ufw_verdict, |s: &AppState| s
        .firmware
        .ufw
        .verdict()
        .localize(tr(s)));
    sync!(FirmwareBridge.set_uboot_device_ready, |s: &AppState| s
        .uboot_target()
        .is_some());
    sync!(FirmwareBridge.set_uboot_device_label, |s: &AppState| s
        .uboot_readiness()
        .localize(tr(s)));
    sync!(FirmwareBridge.set_flashing_in_progress, |s: &AppState| s
        .firmware
        .flashing);
    sync!(FirmwareBridge.set_flash_progress_percent, |s: &AppState| {
        i32::from(s.firmware.progress_percent)
    });
    sync!(FirmwareBridge.set_flash_stage_text, |s: &AppState| {
        i18n::flash_stage_line(tr(s), &s.firmware.stage)
    });
    sync!(FirmwareBridge.set_flash_log_text, |s: &AppState| {
        i18n::flash_log_text(tr(s), &s.firmware.log)
    });

    // Linux quirk.
    sync!(QuirkBridge.set_headset_quirk_active, |s: &AppState| s
        .linux_quirk
        .headset_quirk);
    sync!(QuirkBridge.set_dongle_quirk_active, |s: &AppState| s
        .linux_quirk
        .dongle_quirk);
    sync!(
        QuirkBridge.set_detected_usb_ports_summary,
        |s: &AppState| i18n::quirk_ports_line(tr(s), &s.linux_quirk)
    );
    sync!(QuirkBridge.set_vendor_hid_descriptor_ok, |s: &AppState| s
        .linux_quirk
        .descriptors_ok);
    sync!(QuirkBridge.set_last_action_result, |s: &AppState| s
        .linux_quirk
        .last_result
        .as_ref()
        .map(|notice| notice.localize(tr(s)))
        .unwrap_or_default());
    sync!(QuirkBridge.set_last_action_tone, |s: &AppState| s
        .linux_quirk
        .last_result_tone()
        .ui());
    sync!(QuirkBridge.set_usbcore_builtin, |s: &AppState| s
        .linux_quirk
        .usbcore_builtin
        == Some(true));
    sync!(QuirkBridge.set_usbcore_module, |s: &AppState| s
        .linux_quirk
        .usbcore_builtin
        == Some(false));
    // Persistent configuration snippets come from `linux_quirk`, the same
    // source the installer writes; they never change after the first render.
    if old.is_none() {
        ui.global::<QuirkBridge>()
            .set_cmdline_snippet(text(linux_quirk::kernel_cmdline_option()));
        ui.global::<QuirkBridge>()
            .set_modprobe_snippet(text(linux_quirk::modprobe_conf().trim_end()));
        ui.global::<QuirkBridge>()
            .set_udev_snippet(text(linux_quirk::udev_rules().trim_end()));
    }
}

/// Update `current` in place when the row count matches; otherwise (or when
/// there is no model owned by the controller yet) return a replacement.
pub(crate) fn sync_rows<T: Clone + PartialEq + 'static>(
    current: Option<ModelRc<T>>,
    rows: &[T],
) -> Option<ModelRc<T>> {
    let replacement = || Some(ModelRc::new(VecModel::from(rows.to_vec())));
    let Some(model) = current.filter(|model| model.row_count() == rows.len()) else {
        return replacement();
    };
    for (index, row) in rows.iter().enumerate() {
        if model.row_data(index).as_ref() != Some(row) {
            model.set_row_data(index, row.clone());
            if model.row_data(index).as_ref() != Some(row) {
                return replacement();
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
