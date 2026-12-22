//! Pure HECATE G3 Wireless HID codec.
//!
//! Wire specification: `docs/protocol/hecate-hid-protocol.md`. One message is
//! exactly one 64-byte HID report:
//!
//! ```text
//! offset  0     1  2     3     4     5 .. 3+LEN   4+LEN .. 63
//!         RID   35 BB   LEN   CMD   PAYLOAD       PADDING
//! ```
//!
//! `LEN` counts the command byte plus the payload, so it is never zero. There is
//! no checksum and no sequence number: a reply is matched by channel, command
//! and reply shape.
//!
//! Channels sharing the layout:
//!
//! | Channel | Report ID | Magic | Notes |
//! |---|---|---|---|
//! | [`Channel::Headset`] | `E0` | `35 BB` | direct USB headset main channel |
//! | [`Channel::Dongle`] | `D0` | `35 BB` | 2.4 GHz dongle main channel |
//! | [`Channel::DongleLocal`] | `02` | `AA 55` request, `55 AA` reply | dongle-local records |
//! | [`Channel::HeadsetLighting`] | `ED` | `35 BB` | headset settings namespace |
//!
//! The dongle also accepts a prefixed main-channel envelope
//! (`02 D0 35 BB ...` request, `02 D1 35 BB ...` reply), produced by some host
//! stacks through the report-02 collection. [`decode`] accepts both forms.
//!
//! Safety guards encoded here:
//! - `ED 0F` is a lighting write on the *headset* and mutates association state
//!   on the dongle. Requests are typed per channel ([`MainRequest`],
//!   [`LightingRequest`], [`LocalRequest`]): a lighting request encodes only to
//!   [`Channel::HeadsetLighting`], and a raw main-channel command byte `ED` is
//!   rejected by [`Frame::new`].
//! - Dongle-local requests are limited to the firmware-documented `80`, `81`,
//!   `82` and `83` opcodes.

use std::fmt;

use crate::common::OFF_TIMER_MINUTES;
pub use crate::common::{FirmwareVersion, MacAddress, MacState, PromptVolume, RangeError};

/// HECATE USB vendor ID shared by the headset and the dongle.
pub const VENDOR_ID: u16 = 0x35BB;
/// Headset product ID (USB sound-card mode only).
pub const HEADSET_PRODUCT_ID: u16 = 0xA21F;
/// 2.4 GHz dongle product ID.
pub const DONGLE_PRODUCT_ID: u16 = 0xA220;
/// Jieli bootloader VID, entered with main-channel command `03`.
pub const BOOTLOADER_VENDOR_ID: u16 = 0x4C4A;
/// Jieli bootloader PID.
pub const BOOTLOADER_PRODUCT_ID: u16 = 0x3442;

/// Vendor HID usage page of the control collections.
pub const VENDOR_USAGE_PAGE: u16 = 0xFF01;
/// Vendor HID usage of the control collections.
pub const VENDOR_USAGE: u16 = 0x0001;
/// First bytes of the vendor HID report descriptor (`06 01 FF 09 01`).
pub const VENDOR_DESCRIPTOR_PREFIX: [u8; 5] = [0x06, 0x01, 0xFF, 0x09, 0x01];

/// Report ID of the dongle-local collection.
pub const REPORT_ID: u8 = 0x02;
/// Every HID report is 64 bytes, including its report ID.
pub const REPORT_SIZE: usize = 64;
/// Maximum logical length (`CMD` + `PAYLOAD`).
pub const MAX_LOGICAL_LEN: usize = 60;
/// Maximum payload before the 64-byte report is exceeded.
pub const MAX_PAYLOAD: usize = MAX_LOGICAL_LEN - 1;

/// Headset main-channel report ID.
pub const HEADSET_REPORT_ID: u8 = 0xE0;
/// Dongle main-channel report ID.
pub const DONGLE_REPORT_ID: u8 = 0xD0;
/// Dongle-local report ID.
pub const DONGLE_LOCAL_REPORT_ID: u8 = 0x02;
/// Headset settings-namespace (lighting) report ID.
pub const LIGHTING_REPORT_ID: u8 = 0xED;

/// Magic of the main channel and the lighting namespace.
pub const MAIN_MAGIC: [u8; 2] = [0x35, 0xBB];
/// Dongle-local request magic.
pub const LOCAL_REQUEST_MAGIC: [u8; 2] = [0xAA, 0x55];
/// Dongle-local reply magic.
pub const LOCAL_REPLY_MAGIC: [u8; 2] = [0x55, 0xAA];
/// Full request prefix of the dongle-local channel.
pub const LOCAL_REQUEST_PREFIX: [u8; 3] = [0x02, 0xAA, 0x55];
/// Full reply prefix of the dongle-local channel.
pub const LOCAL_REPLY_PREFIX: [u8; 3] = [0x02, 0x55, 0xAA];
/// Prefixed dongle main-channel request (`02 D0 35 BB`).
pub const PREFIXED_DONGLE_REQUEST: [u8; 4] = [0x02, 0xD0, 0x35, 0xBB];
/// Prefixed dongle main-channel reply (`02 D1 35 BB`).
pub const PREFIXED_DONGLE_REPLY: [u8; 4] = [0x02, 0xD1, 0x35, 0xBB];

/// Input bits of the validated 63-byte vendor IN report.
pub const VENDOR_REPORT_BITS: u32 = 504;

/// Physical device a channel belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeviceRole {
    Headset,
    Dongle,
}

impl DeviceRole {
    pub const fn product_id(self) -> u16 {
        match self {
            Self::Headset => HEADSET_PRODUCT_ID,
            Self::Dongle => DONGLE_PRODUCT_ID,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Headset => "headset",
            Self::Dongle => "dongle",
        }
    }

    pub const fn from_product_id(product_id: u16) -> Option<Self> {
        match product_id {
            HEADSET_PRODUCT_ID => Some(Self::Headset),
            DONGLE_PRODUCT_ID => Some(Self::Dongle),
            _ => None,
        }
    }
}

impl fmt::Display for DeviceRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// One wire channel. Report ID plus magic select the channel unambiguously.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Channel {
    Headset,
    Dongle,
    DongleLocal,
    HeadsetLighting,
}

impl Channel {
    pub const fn report_id(self) -> u8 {
        match self {
            Self::Headset => HEADSET_REPORT_ID,
            Self::Dongle => DONGLE_REPORT_ID,
            Self::DongleLocal => DONGLE_LOCAL_REPORT_ID,
            Self::HeadsetLighting => LIGHTING_REPORT_ID,
        }
    }

    pub const fn role(self) -> DeviceRole {
        match self {
            Self::Headset | Self::HeadsetLighting => DeviceRole::Headset,
            Self::Dongle | Self::DongleLocal => DeviceRole::Dongle,
        }
    }

    pub const fn product_id(self) -> u16 {
        self.role().product_id()
    }

    pub const fn is_main(self) -> bool {
        match self {
            Self::Headset | Self::Dongle => true,
            Self::DongleLocal | Self::HeadsetLighting => false,
        }
    }

    /// Magic written by the host for this channel.
    pub const fn request_magic(self) -> [u8; 2] {
        match self {
            Self::DongleLocal => LOCAL_REQUEST_MAGIC,
            Self::Headset | Self::Dongle | Self::HeadsetLighting => MAIN_MAGIC,
        }
    }

    /// Magic expected in a device reply for this channel.
    pub const fn reply_magic(self) -> [u8; 2] {
        match self {
            Self::DongleLocal => LOCAL_REPLY_MAGIC,
            Self::Headset | Self::Dongle | Self::HeadsetLighting => MAIN_MAGIC,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Headset => "headset",
            Self::Dongle => "dongle",
            Self::DongleLocal => "dongle-local",
            Self::HeadsetLighting => "headset-lighting",
        }
    }

    pub const fn main(role: DeviceRole) -> Self {
        match role {
            DeviceRole::Headset => Self::Headset,
            DeviceRole::Dongle => Self::Dongle,
        }
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Map a report ID back to the channel it carries for one physical device.
///
/// `02` is the dongle-local channel; the headset never exposes it. `ED` is
/// only meaningful on the headset.
pub const fn channel_for_report_id(role: DeviceRole, report_id: u8) -> Option<Channel> {
    match (role, report_id) {
        (DeviceRole::Headset, HEADSET_REPORT_ID) => Some(Channel::Headset),
        (DeviceRole::Headset, LIGHTING_REPORT_ID) => Some(Channel::HeadsetLighting),
        (DeviceRole::Dongle, DONGLE_REPORT_ID) => Some(Channel::Dongle),
        (DeviceRole::Dongle, DONGLE_LOCAL_REPORT_ID) => Some(Channel::DongleLocal),
        _ => None,
    }
}

/// Codec and command-validation failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("unsupported HID report ID {0:02X}")]
    UnsupportedReportId(u8),
    #[error("report must be 5..={max} bytes, got {0}", max = REPORT_SIZE)]
    InvalidReportSize(usize),
    #[error("report {report_id:02X}: expected magic {expected:02X?}, got {actual:02X?}")]
    MagicMismatch {
        report_id: u8,
        expected: [u8; 2],
        actual: [u8; 2],
    },
    #[error("logical length {0} is outside 1..={max}", max = MAX_LOGICAL_LEN)]
    InvalidLogicalLength(u8),
    #[error("truncated report: need {needed} bytes, have {available}")]
    TruncatedReport { needed: usize, available: usize },
    #[error("payload of {0} bytes exceeds the {max}-byte maximum", max = MAX_PAYLOAD)]
    PayloadTooLong(usize),
    #[error("command {0:02X} is not a main-channel opcode; lighting uses report ED")]
    UnsupportedMainCommand(u8),
    #[error("dongle-local command {0:02X} is not one of 80, 81, 82, 83")]
    UnsupportedLocalCommand(u8),
    #[error("unsupported lighting opcode {0:02X}")]
    UnsupportedLightingOpcode(u8),
    #[error("command {command:02X} cannot be sent on channel {channel}")]
    WrongChannel { channel: Channel, command: u8 },
    #[error("expected {expected}, got command {actual:02X}")]
    UnexpectedCommand { expected: &'static str, actual: u8 },
    #[error("expected {expected}, got {actual} payload bytes")]
    UnexpectedPayloadLength {
        expected: &'static str,
        actual: usize,
    },
    #[error("{field} value {value} is out of range")]
    ValueOutOfRange { field: &'static str, value: u8 },
    #[error("malformed HID report descriptor: {0}")]
    MalformedHidDescriptor(&'static str),
    #[error("malformed value: {0}")]
    MalformedValue(&'static str),
}

impl From<RangeError> for ProtocolError {
    fn from(error: RangeError) -> Self {
        Self::ValueOutOfRange {
            field: error.field,
            value: error.value,
        }
    }
}

/// Logical frame, independent of padding and of the prefixed envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    channel: Channel,
    command: u8,
    payload: Vec<u8>,
}

impl Frame {
    /// Build a frame and enforce the channel/command invariants.
    pub fn new(
        channel: Channel,
        command: u8,
        payload: impl Into<Vec<u8>>,
    ) -> Result<Self, ProtocolError> {
        let payload = payload.into();
        validate_parts(channel, command, payload.len())?;
        Ok(Self {
            channel,
            command,
            payload,
        })
    }

    /// Frame for a typed request, whose channel, opcode and payload length
    /// are correct by construction (covered by `typed_requests_are_valid`).
    fn typed(channel: Channel, command: u8, payload: Vec<u8>) -> Self {
        debug_assert!(validate_parts(channel, command, payload.len()).is_ok());
        Self {
            channel,
            command,
            payload,
        }
    }

    pub fn channel(&self) -> Channel {
        self.channel
    }

    pub fn command(&self) -> u8 {
        self.command
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// `LEN` as it appears on the wire.
    pub fn logical_len(&self) -> u8 {
        (self.payload.len() + 1) as u8
    }

    /// Does `self` claim to answer `request`? Shape checks are callers' business.
    pub fn is_reply_to(&self, request: &Frame) -> bool {
        self.channel == request.channel && self.command == request.command
    }

    /// Encode to the canonical 64-byte report, zero padded.
    pub fn encode(&self) -> Result<[u8; REPORT_SIZE], ProtocolError> {
        validate_parts(self.channel, self.command, self.payload.len())?;
        let mut report = [0u8; REPORT_SIZE];
        report[0] = self.channel.report_id();
        let magic = self.channel.request_magic();
        report[1] = magic[0];
        report[2] = magic[1];
        report[3] = self.logical_len();
        report[4] = self.command;
        report[5..5 + self.payload.len()].copy_from_slice(&self.payload);
        Ok(report)
    }

    /// Encode as `02 D0 35 BB LEN CMD ...` for the dongle main channel.
    pub fn encode_prefixed_dongle(&self) -> Result<[u8; REPORT_SIZE], ProtocolError> {
        if self.channel != Channel::Dongle {
            return Err(ProtocolError::WrongChannel {
                channel: self.channel,
                command: self.command,
            });
        }
        if self.payload.len() > REPORT_SIZE - 6 {
            return Err(ProtocolError::PayloadTooLong(self.payload.len()));
        }
        validate_parts(self.channel, self.command, self.payload.len())?;
        let mut report = [0u8; REPORT_SIZE];
        report[..4].copy_from_slice(&PREFIXED_DONGLE_REQUEST);
        report[4] = self.logical_len();
        report[5] = self.command;
        report[6..6 + self.payload.len()].copy_from_slice(&self.payload);
        Ok(report)
    }
}

fn validate_parts(channel: Channel, command: u8, payload_len: usize) -> Result<(), ProtocolError> {
    if payload_len > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLong(payload_len));
    }
    match channel {
        Channel::DongleLocal => {
            if !(0x80..=0x83).contains(&command) {
                return Err(ProtocolError::UnsupportedLocalCommand(command));
            }
        }
        Channel::HeadsetLighting => {
            if !matches!(command, 0x00 | 0x02 | 0x0F) {
                return Err(ProtocolError::UnsupportedLightingOpcode(command));
            }
        }
        Channel::Headset | Channel::Dongle => {
            // ED is a report, not a main-channel opcode. Never let a caller
            // reach the dongle's ED/0F association-mutating handler.
            if command == LIGHTING_REPORT_ID {
                return Err(ProtocolError::UnsupportedMainCommand(command));
            }
        }
    }
    Ok(())
}

/// Decode a canonical or prefixed 64-byte report.
pub fn decode(report: &[u8]) -> Result<Frame, ProtocolError> {
    if report.len() < 5 || report.len() > REPORT_SIZE {
        return Err(ProtocolError::InvalidReportSize(report.len()));
    }
    match report[0] {
        DONGLE_LOCAL_REPORT_ID => decode_dongle_local(report),
        HEADSET_REPORT_ID => decode_main(Channel::Headset, report),
        DONGLE_REPORT_ID => decode_main(Channel::Dongle, report),
        LIGHTING_REPORT_ID => decode_main(Channel::HeadsetLighting, report),
        other => Err(ProtocolError::UnsupportedReportId(other)),
    }
}

fn decode_main(channel: Channel, report: &[u8]) -> Result<Frame, ProtocolError> {
    let magic = [report[1], report[2]];
    if magic != MAIN_MAGIC {
        return Err(ProtocolError::MagicMismatch {
            report_id: report[0],
            expected: MAIN_MAGIC,
            actual: magic,
        });
    }
    decode_layout(channel, report, 3, 4)
}

fn decode_layout(
    channel: Channel,
    report: &[u8],
    length_offset: usize,
    command_offset: usize,
) -> Result<Frame, ProtocolError> {
    let length = report[length_offset];
    if length == 0 || usize::from(length) > MAX_LOGICAL_LEN {
        return Err(ProtocolError::InvalidLogicalLength(length));
    }
    let needed = command_offset + usize::from(length);
    if needed > report.len() {
        return Err(ProtocolError::TruncatedReport {
            needed,
            available: report.len(),
        });
    }
    let command = report[command_offset];
    let payload = report[command_offset + 1..needed].to_vec();
    // Request allowlists prevent unsafe writes, but do not describe all
    // inbound commands (notably the command-only ED/01 reply).
    Ok(Frame {
        channel,
        command,
        payload,
    })
}

fn decode_dongle_local(report: &[u8]) -> Result<Frame, ProtocolError> {
    match [report[1], report[2]] {
        LOCAL_REQUEST_MAGIC | LOCAL_REPLY_MAGIC => {
            decode_layout(Channel::DongleLocal, report, 3, 4)
        }
        [0xD0 | 0xD1, 0x35] => {
            if report[3] != 0xBB {
                return Err(ProtocolError::MagicMismatch {
                    report_id: report[0],
                    expected: MAIN_MAGIC,
                    actual: [report[2], report[3]],
                });
            }
            if report.len() < 6 {
                return Err(ProtocolError::TruncatedReport {
                    needed: 6,
                    available: report.len(),
                });
            }
            decode_layout(Channel::Dongle, report, 4, 5)
        }
        magic => Err(ProtocolError::MagicMismatch {
            report_id: report[0],
            expected: LOCAL_REQUEST_MAGIC,
            actual: magic,
        }),
    }
}

/// Dongle-local version, rendered as the firmware spells it (`V1.0.8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DongleFirmwareVersion(pub FirmwareVersion);

impl DongleFirmwareVersion {
    /// Parse the ASCII payload `V<major>.<minor>.<patch>\0`.
    pub fn parse_ascii(payload: &[u8]) -> Result<Self, ProtocolError> {
        let body = payload
            .strip_suffix(&[0])
            .ok_or(ProtocolError::MalformedValue(
                "dongle version lacks NUL terminator",
            ))?;
        let text = std::str::from_utf8(body)
            .map_err(|_| ProtocolError::MalformedValue("dongle version is not ASCII"))?;
        let rest = text.strip_prefix('V').ok_or(ProtocolError::MalformedValue(
            "dongle version lacks V prefix",
        ))?;
        let mut parts = rest.split('.');
        let major = parse_version_part(parts.next())?;
        let minor = parse_version_part(parts.next())?;
        let patch = parse_version_part(parts.next())?;
        if parts.next().is_some() {
            return Err(ProtocolError::MalformedValue(
                "dongle version has too many components",
            ));
        }
        Ok(Self(FirmwareVersion::new(major, minor, patch)))
    }

    pub const fn version(self) -> FirmwareVersion {
        self.0
    }
}

fn parse_version_part(part: Option<&str>) -> Result<u8, ProtocolError> {
    let part = part.ok_or(ProtocolError::MalformedValue(
        "dongle version needs three components",
    ))?;
    if part.is_empty() {
        return Err(ProtocolError::MalformedValue(
            "dongle version component is empty",
        ));
    }
    part.parse::<u8>()
        .map_err(|_| ProtocolError::MalformedValue("dongle version component is not a byte"))
}

impl fmt::Display for DongleFirmwareVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "V{}", self.0)
    }
}

/// Wireless status carried by main-channel command `00`.
///
/// `payload[0]` is the RF-linked flag (absolute byte 5), `payload[1]` the
/// battery percentage and `payload[2]` the raw power/status byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WirelessStatus {
    pub rf_connected: bool,
    pub battery_raw: u8,
    /// Raw percentage byte; values above 100 are invalid, not a full battery.
    pub battery_percent: u8,
    pub power_raw: u8,
}

impl WirelessStatus {
    pub const fn new(rf_connected: bool, battery_raw: u8, power_raw: u8) -> Self {
        Self {
            rf_connected,
            battery_raw,
            battery_percent: battery_raw,
            power_raw,
        }
    }
}

fn validate_battery_percent(value: u8) -> Result<u8, ProtocolError> {
    if value > 100 {
        return Err(ProtocolError::ValueOutOfRange {
            field: "battery percentage",
            value,
        });
    }
    Ok(value)
}

/// Combined status reply (command `00`) with both version tuples.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombinedInfo {
    pub channel: Channel,
    pub status: WirelessStatus,
    /// Headset firmware from payload bytes 3..6.
    pub headset_firmware: FirmwareVersion,
    /// Dongle firmware from payload bytes 6..9; a dongle echo, not an
    /// independent dongle-local readback.
    pub dongle_firmware: FirmwareVersion,
}

impl CombinedInfo {
    pub fn rf_connected(&self) -> bool {
        self.status.rf_connected
    }

    pub fn battery_percent(&self) -> u8 {
        self.status.battery_percent
    }
}

/// Direct/dongle battery reply (command `01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryStatus {
    pub battery_raw: u8,
    pub battery_percent: u8,
    pub power_raw: u8,
}

/// Decode the nine-byte status payload of main-channel command `00`.
pub fn decode_combined_info(frame: &Frame) -> Result<CombinedInfo, ProtocolError> {
    if !frame.channel.is_main() {
        return Err(ProtocolError::WrongChannel {
            channel: frame.channel,
            command: frame.command,
        });
    }
    if frame.command != 0x00 {
        return Err(ProtocolError::UnexpectedCommand {
            expected: "combined info (00)",
            actual: frame.command,
        });
    }
    if frame.payload.len() != 9 {
        return Err(ProtocolError::UnexpectedPayloadLength {
            expected: "nine-byte combined info payload",
            actual: frame.payload.len(),
        });
    }
    let p = &frame.payload;
    validate_battery_percent(p[1])?;
    let status = WirelessStatus::new(p[0] == 1, p[1], p[2]);
    Ok(CombinedInfo {
        channel: frame.channel,
        status,
        headset_firmware: FirmwareVersion::from_bytes([p[3], p[4], p[5]]),
        dongle_firmware: FirmwareVersion::from_bytes([p[6], p[7], p[8]]),
    })
}

/// Decode just the wireless-status fields of command `00`.
pub fn decode_wireless_status(frame: &Frame) -> Result<WirelessStatus, ProtocolError> {
    decode_combined_info(frame).map(|info| info.status)
}

/// Headset version tuple.
///
/// Command `00` carries it at payload bytes 3..6. Main-channel command `01` is
/// also accepted with the tuple at payload bytes 0..3, because some hosts build
/// a dedicated version request that way.
pub fn decode_headset_firmware(frame: &Frame) -> Result<FirmwareVersion, ProtocolError> {
    let p = &frame.payload;
    match (frame.command, p.len()) {
        (0x00, 9) => Ok(FirmwareVersion::from_bytes([p[3], p[4], p[5]])),
        (0x01, len) if len >= 3 => Ok(FirmwareVersion::from_bytes([p[0], p[1], p[2]])),
        (0x00, actual) => Err(ProtocolError::UnexpectedPayloadLength {
            expected: "nine-byte combined info payload",
            actual,
        }),
        (0x01, actual) => Err(ProtocolError::UnexpectedPayloadLength {
            expected: "at least three version bytes",
            actual,
        }),
        (command, _) => Err(ProtocolError::UnexpectedCommand {
            expected: "combined info (00) or firmware version (01)",
            actual: command,
        }),
    }
}

/// Decode main-channel battery reply `01`. The dongle may answer with the
/// command byte only; that shape is not a battery readback.
pub fn decode_battery_status(frame: &Frame) -> Result<BatteryStatus, ProtocolError> {
    if frame.command != 0x01 {
        return Err(ProtocolError::UnexpectedCommand {
            expected: "battery status (01)",
            actual: frame.command,
        });
    }
    if frame.payload.len() < 2 {
        return Err(ProtocolError::UnexpectedPayloadLength {
            expected: "two battery/power bytes",
            actual: frame.payload.len(),
        });
    }
    let battery_raw = frame.payload[0];
    Ok(BatteryStatus {
        battery_raw,
        battery_percent: validate_battery_percent(battery_raw)?,
        power_raw: frame.payload[1],
    })
}

/// Decode main-channel command `02`.
pub fn decode_mac(frame: &Frame) -> Result<MacAddress, ProtocolError> {
    if !frame.channel.is_main() {
        return Err(ProtocolError::WrongChannel {
            channel: frame.channel,
            command: frame.command,
        });
    }
    if frame.command != 0x02 {
        return Err(ProtocolError::UnexpectedCommand {
            expected: "device MAC (02)",
            actual: frame.command,
        });
    }
    if frame.payload.len() != 6 {
        return Err(ProtocolError::UnexpectedPayloadLength {
            expected: "six-byte MAC payload",
            actual: frame.payload.len(),
        });
    }
    let mut bytes = [0u8; 6];
    bytes.copy_from_slice(&frame.payload);
    Ok(MacAddress::new(bytes))
}

/// Decode dongle-local command `83`.
pub fn decode_dongle_version(frame: &Frame) -> Result<DongleFirmwareVersion, ProtocolError> {
    if frame.channel != Channel::DongleLocal {
        return Err(ProtocolError::WrongChannel {
            channel: frame.channel,
            command: frame.command,
        });
    }
    if frame.command != 0x83 {
        return Err(ProtocolError::UnexpectedCommand {
            expected: "dongle-local version (83)",
            actual: frame.command,
        });
    }
    DongleFirmwareVersion::parse_ascii(&frame.payload)
}

/// Read-only dongle-local record from command `80` (firmware label
/// `CMD_GET_DEVICE_MAC`). Field semantics are not established; keep it raw.
/// The observed reply carries a status byte plus 16 record bytes; variants with
/// a longer record are retained rather than truncated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DongleDeviceRecord {
    pub status: u8,
    pub record: Vec<u8>,
}

impl DongleDeviceRecord {
    pub fn is_uninitialized(&self) -> bool {
        self.record.iter().all(|&byte| byte == 0)
    }

    pub fn record_hex(&self) -> String {
        self.record
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join("")
    }
}

/// Decode dongle-local command `80`.
pub fn decode_dongle_record(frame: &Frame) -> Result<DongleDeviceRecord, ProtocolError> {
    if frame.channel != Channel::DongleLocal {
        return Err(ProtocolError::WrongChannel {
            channel: frame.channel,
            command: frame.command,
        });
    }
    if frame.command != 0x80 {
        return Err(ProtocolError::UnexpectedCommand {
            expected: "dongle-local device record (80)",
            actual: frame.command,
        });
    }
    if frame.payload.len() < 2 {
        return Err(ProtocolError::UnexpectedPayloadLength {
            expected: "status byte plus a dongle record",
            actual: frame.payload.len(),
        });
    }
    Ok(DongleDeviceRecord {
        status: frame.payload[0],
        record: frame.payload[1..].to_vec(),
    })
}

/// Acknowledged reply payload. A zero status confirms transport delivery only,
/// never that a setting took effect or that a value now reads back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    pub status: u8,
    pub extra: Vec<u8>,
}

impl Ack {
    pub fn is_success(&self) -> bool {
        self.status == 0
    }
}

pub fn decode_ack(frame: &Frame) -> Result<Ack, ProtocolError> {
    // ED/0F acknowledges with logical length 1; bytes outside that length
    // are padding, not a status. Normalize that explicit ACK to success.
    if frame.channel == Channel::HeadsetLighting
        && frame.command == 0x0F
        && frame.payload.is_empty()
    {
        return Ok(Ack {
            status: 0,
            extra: Vec::new(),
        });
    }
    let Some((&status, extra)) = frame.payload.split_first() else {
        return Err(ProtocolError::UnexpectedPayloadLength {
            expected: "at least one acknowledgement byte",
            actual: 0,
        });
    };
    Ok(Ack {
        status,
        extra: extra.to_vec(),
    })
}

/// Selectors `00` and `01` of main-channel command `06`.
///
/// Neither value is an on/off gate. Headset firmware `0x0601277E` (dispatch
/// entry `6`) loads a graph table on the onboard node through
/// `0x0602154C(node, index)`. The node is `EQ111` in USB/PC mode and
/// `EMusicEqBt` otherwise. The live gaming flag, read by `0x06008F94()`,
/// chooses the table:
///
/// - `Off` (`06 00`): table 4, the all-zero flat curve. With the live flag set,
///   the handler also calls `0x0601A892(0, 0, 300)`, `0x0601B4BC(0)` and
///   `0x0600F7F6(1)`.
/// - `On` (`06 01`): table 0 (flat) when the live flag is clear, or table 1
///   (the Gaming curve) when it is set, with the same follow-up calls.
///
/// The `02 06 00` acknowledgement is identical for every payload, so it does
/// not confirm the loaded table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnboardSoundGate {
    /// `06 00`: table 4, the all-zero flat curve.
    Off,
    /// `06 01`: table 0 (flat) or table 1 (Gaming curve) by the live gaming flag.
    On,
}

impl OnboardSoundGate {
    pub const fn value(self) -> u8 {
        match self {
            Self::Off => 0x00,
            Self::On => 0x01,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "onboard sound off",
            Self::On => "onboard sound on",
        }
    }
}

/// Prompt-tone selectors `02` and `03` of main-channel command `06`.
///
/// They never load a graph table and never write the regular selector (VM
/// record `0x0E`). Each calls `0x0600F7F6(x)`, which stores `x` in the reported
/// gaming flag `b[0x1471BD]` (RAM only), and then plays a prompt through
/// `0x06007A98`:
///
/// - `Balanced` (`06 02`): flag `0`, prompt `tone_en/game_out.*`.
/// - `Fps` (`06 03`): flag `1`, prompt `tone_en/game_in.*`.
///
/// While the flag is nonzero, Bluetooth `C4` is refused (`0x0600F7DC` returns
/// `0xFF`), so `Fps` blocks Bluetooth EQ selection until `Balanced` clears the
/// flag. The variant names are historical; the prompt literals are the
/// firmware's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundMode {
    /// `06 02`: clears the reported gaming flag and plays `tone_en/game_out.*`.
    Balanced,
    /// `06 03`: sets the reported gaming flag and plays `tone_en/game_in.*`.
    Fps,
}

impl SoundMode {
    pub const fn value(self) -> u8 {
        match self {
            Self::Balanced => 0x02,
            Self::Fps => 0x03,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::Fps => "fps",
        }
    }
}

/// Any command-`06` value: onboard table selector or prompt-tone trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundControl {
    Gate(OnboardSoundGate),
    Mode(SoundMode),
}

impl SoundControl {
    pub const fn value(self) -> u8 {
        match self {
            Self::Gate(gate) => gate.value(),
            Self::Mode(mode) => mode.value(),
        }
    }
}

impl From<OnboardSoundGate> for SoundControl {
    fn from(gate: OnboardSoundGate) -> Self {
        Self::Gate(gate)
    }
}

impl From<SoundMode> for SoundControl {
    fn from(mode: SoundMode) -> Self {
        Self::Mode(mode)
    }
}

/// Offered auto-off values of main-channel command `04`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AutoOffTimer {
    Disabled,
    Minutes10,
    Minutes20,
    Minutes30,
    Minutes60,
    Minutes90,
}

impl AutoOffTimer {
    pub const OFFERED_MINUTES: [u8; 6] = OFF_TIMER_MINUTES;

    pub const fn minutes(self) -> u8 {
        match self {
            Self::Disabled => 0,
            Self::Minutes10 => 10,
            Self::Minutes20 => 20,
            Self::Minutes30 => 30,
            Self::Minutes60 => 60,
            Self::Minutes90 => 90,
        }
    }

    pub const fn from_minutes(minutes: u8) -> Result<Self, ProtocolError> {
        match minutes {
            0 => Ok(Self::Disabled),
            10 => Ok(Self::Minutes10),
            20 => Ok(Self::Minutes20),
            30 => Ok(Self::Minutes30),
            60 => Ok(Self::Minutes60),
            90 => Ok(Self::Minutes90),
            value => Err(ProtocolError::ValueOutOfRange {
                field: "auto-off minutes",
                value,
            }),
        }
    }
}

/// Connection-mode selector of main-channel command `0B`.
///
/// All three can change or remove the current USB interface; recovery may need
/// a physical reconnect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionMode {
    Wireless24GHz,
    Bluetooth,
    WiredUsb,
}

impl ConnectionMode {
    pub const fn value(self) -> u8 {
        match self {
            Self::Wireless24GHz => 0x00,
            Self::Bluetooth => 0x01,
            Self::WiredUsb => 0x02,
        }
    }

    pub const fn from_value(value: u8) -> Option<Self> {
        match value {
            0x00 => Some(Self::Wireless24GHz),
            0x01 => Some(Self::Bluetooth),
            0x02 => Some(Self::WiredUsb),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Wireless24GHz => "2.4 GHz",
            Self::Bluetooth => "bluetooth",
            Self::WiredUsb => "wired USB",
        }
    }
}

/// Selector of main-channel command `08`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetScope {
    /// `08 00` — clear Bluetooth bonds.
    BluetoothBonds,
    /// `08 01` — factory reset.
    FactoryDefaults,
}

impl ResetScope {
    pub const fn value(self) -> u8 {
        match self {
            Self::BluetoothBonds => 0x00,
            Self::FactoryDefaults => 0x01,
        }
    }
}

/// Lighting animation mode (`ED 0F` payload byte 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightingMode {
    /// `00` — steady.
    Steady,
    /// `01` — breathing.
    Breathing,
    /// `02` — palette cycling.
    Palette,
    /// `FF` — off.
    Off,
}

impl LightingMode {
    pub const fn value(self) -> u8 {
        match self {
            Self::Steady => 0x00,
            Self::Breathing => 0x01,
            Self::Palette => 0x02,
            Self::Off => 0xFF,
        }
    }

    pub const fn from_value(value: u8) -> Option<Self> {
        match value {
            0x00 => Some(Self::Steady),
            0x01 => Some(Self::Breathing),
            0x02 => Some(Self::Palette),
            0xFF => Some(Self::Off),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Steady => "steady",
            Self::Breathing => "breathing",
            Self::Palette => "palette",
            Self::Off => "off",
        }
    }
}

/// Payload layout of an `ED 00` reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightingLayout {
    /// Direct-USB eight-byte payload with a reserved byte at index 4.
    DirectEightByte,
    /// Compact seven-byte RF payload without the reserved byte.
    CompactRfSevenByte,
}

/// Decoded `ED 00` lighting status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightingState {
    pub enabled: bool,
    pub mode: LightingMode,
    pub mode_raw: u8,
    /// Animation speed, firmware accepts `1..=10`.
    pub speed: u8,
    /// Brightness in tenths, firmware accepts `1..=10` (100 % == 10).
    pub brightness_level: u8,
    /// Three LED component bytes in firmware order.
    pub components: [u8; 3],
    pub layout: LightingLayout,
}

impl LightingState {
    pub const fn brightness_percent(self) -> u8 {
        self.brightness_level.saturating_mul(10)
    }
}

/// Decode the `ED 00` reply in either observed layout.
pub fn decode_lighting_state(frame: &Frame) -> Result<LightingState, ProtocolError> {
    if frame.channel != Channel::HeadsetLighting {
        return Err(ProtocolError::WrongChannel {
            channel: frame.channel,
            command: frame.command,
        });
    }
    if frame.command != 0x00 {
        return Err(ProtocolError::UnexpectedCommand {
            expected: "lighting status (ED 00)",
            actual: frame.command,
        });
    }
    let layout = match frame.payload.len() {
        8 => LightingLayout::DirectEightByte,
        7 => LightingLayout::CompactRfSevenByte,
        actual => {
            return Err(ProtocolError::UnexpectedPayloadLength {
                expected: "seven- or eight-byte lighting status",
                actual,
            })
        }
    };
    let p = &frame.payload;
    let components = match layout {
        LightingLayout::DirectEightByte => [p[5], p[6], p[7]],
        LightingLayout::CompactRfSevenByte => [p[4], p[5], p[6]],
    };
    Ok(LightingState {
        enabled: p[0] != 0,
        mode: LightingMode::from_value(p[1])
            .ok_or(ProtocolError::MalformedValue("unknown lighting mode"))?,
        mode_raw: p[1],
        speed: p[2],
        brightness_level: p[3],
        components,
        layout,
    })
}

/// Validated `ED 0F` lighting write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightingWrite {
    pub mode: LightingMode,
    /// Accepted internal range `1..=10`.
    pub speed: u8,
    /// Payload brightness in tenths, `1..=10`.
    pub brightness_level: u8,
    pub components: [u8; 3],
}

impl LightingWrite {
    pub const fn new(
        mode: LightingMode,
        speed: u8,
        brightness_level: u8,
        components: [u8; 3],
    ) -> Result<Self, ProtocolError> {
        if speed < 1 || speed > 10 {
            return Err(ProtocolError::ValueOutOfRange {
                field: "lighting speed",
                value: speed,
            });
        }
        if brightness_level < 1 || brightness_level > 10 {
            return Err(ProtocolError::ValueOutOfRange {
                field: "lighting brightness level",
                value: brightness_level,
            });
        }
        Ok(Self {
            mode,
            speed,
            brightness_level,
            components,
        })
    }

    /// Build from a brightness percentage (`10..=100`, step 10).
    pub const fn from_percent(
        mode: LightingMode,
        speed: u8,
        percent: u8,
        components: [u8; 3],
    ) -> Result<Self, ProtocolError> {
        if percent == 0 || percent > 100 || !percent.is_multiple_of(10) {
            return Err(ProtocolError::ValueOutOfRange {
                field: "lighting brightness percent",
                value: percent,
            });
        }
        Self::new(mode, speed, percent / 10, components)
    }

    /// Seven-byte payload: mode, speed, brightness, reserved, r, g, b.
    pub const fn payload(self) -> [u8; 7] {
        [
            self.mode.value(),
            self.speed,
            self.brightness_level,
            0,
            self.components[0],
            self.components[1],
            self.components[2],
        ]
    }
}

/// Main-channel request (`E0` headset / `D0` dongle). The same opcodes are
/// valid on both main channels; [`MainRequest::frame`] picks the report ID from
/// the device role, so a main request can never be encoded on `ED` or `02`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainRequest {
    CombinedInfo,
    Battery,
    MacAddress,
    EnterUboot,
    SetAutoOff(AutoOffTimer),
    SetSound(SoundControl),
    SetPromptVolume(PromptVolume),
    Reset(ResetScope),
    EnterPairing,
    SetConnectionMode(ConnectionMode),
}

impl MainRequest {
    pub const fn command(self) -> u8 {
        match self {
            Self::CombinedInfo => 0x00,
            Self::Battery => 0x01,
            Self::MacAddress => 0x02,
            Self::EnterUboot => 0x03,
            Self::SetAutoOff(_) => 0x04,
            Self::SetSound(_) => 0x06,
            Self::SetPromptVolume(_) => 0x07,
            Self::Reset(_) => 0x08,
            Self::EnterPairing => 0x0A,
            Self::SetConnectionMode(_) => 0x0B,
        }
    }

    fn payload(self) -> Vec<u8> {
        match self {
            Self::CombinedInfo
            | Self::Battery
            | Self::MacAddress
            | Self::EnterUboot
            | Self::EnterPairing => Vec::new(),
            Self::SetAutoOff(timer) => vec![timer.minutes()],
            Self::SetSound(sound) => vec![sound.value()],
            Self::SetPromptVolume(volume) => vec![volume.value()],
            Self::Reset(scope) => vec![scope.value()],
            Self::SetConnectionMode(mode) => vec![mode.value()],
        }
    }

    /// Requests whose delivery is expected to disconnect, change mode or erase
    /// state. Callers must not require an acknowledgement or retry them.
    pub const fn is_disruptive(self) -> bool {
        matches!(
            self,
            Self::EnterUboot | Self::Reset(_) | Self::EnterPairing | Self::SetConnectionMode(_)
        )
    }

    /// Encode for the main channel of `role`.
    pub fn frame(self, role: DeviceRole) -> Frame {
        Frame::typed(Channel::main(role), self.command(), self.payload())
    }
}

/// Headset lighting request (report `ED`). It has exactly one channel, so
/// [`LightingRequest::frame`] takes none: `ED 0F` cannot be addressed to the
/// dongle, whose `0F` handler mutates association state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightingRequest {
    GetLighting,
    SetLightingEnabled(bool),
    SetLighting(LightingWrite),
}

impl LightingRequest {
    pub const fn command(self) -> u8 {
        match self {
            Self::GetLighting => 0x00,
            Self::SetLightingEnabled(_) => 0x02,
            Self::SetLighting(_) => 0x0F,
        }
    }

    fn payload(self) -> Vec<u8> {
        match self {
            Self::GetLighting => Vec::new(),
            Self::SetLightingEnabled(enabled) => vec![u8::from(enabled)],
            Self::SetLighting(write) => write.payload().to_vec(),
        }
    }

    pub fn frame(self) -> Frame {
        Frame::typed(Channel::HeadsetLighting, self.command(), self.payload())
    }
}

/// Dongle-local request (report `02`, `AA 55` magic).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRequest {
    DongleVersion,
    DongleRecord,
    DongleFactoryReset,
}

impl LocalRequest {
    pub const fn command(self) -> u8 {
        match self {
            Self::DongleRecord => 0x80,
            Self::DongleFactoryReset => 0x82,
            Self::DongleVersion => 0x83,
        }
    }

    /// See [`MainRequest::is_disruptive`].
    pub const fn is_disruptive(self) -> bool {
        matches!(self, Self::DongleFactoryReset)
    }

    pub fn frame(self) -> Frame {
        Frame::typed(Channel::DongleLocal, self.command(), Vec::new())
    }
}

/// A fully routed request: the variant fixes the channel, so every value
/// encodes to a valid frame and illegal channel/request pairs do not exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Main(DeviceRole, MainRequest),
    Lighting(LightingRequest),
    Local(LocalRequest),
}

impl Request {
    pub const fn channel(self) -> Channel {
        match self {
            Self::Main(role, _) => Channel::main(role),
            Self::Lighting(_) => Channel::HeadsetLighting,
            Self::Local(_) => Channel::DongleLocal,
        }
    }

    pub const fn command(self) -> u8 {
        match self {
            Self::Main(_, request) => request.command(),
            Self::Lighting(request) => request.command(),
            Self::Local(request) => request.command(),
        }
    }

    pub const fn is_disruptive(self) -> bool {
        match self {
            Self::Main(_, request) => request.is_disruptive(),
            Self::Lighting(_) => false,
            Self::Local(request) => request.is_disruptive(),
        }
    }

    pub fn frame(self) -> Frame {
        match self {
            Self::Main(role, request) => request.frame(role),
            Self::Lighting(request) => request.frame(),
            Self::Local(request) => request.frame(),
        }
    }
}

impl From<LightingRequest> for Request {
    fn from(request: LightingRequest) -> Self {
        Self::Lighting(request)
    }
}

impl From<LocalRequest> for Request {
    fn from(request: LocalRequest) -> Self {
        Self::Local(request)
    }
}

/// Human-readable label for tracing and UI hints.
pub fn command_label(channel: Channel, command: u8) -> &'static str {
    match channel {
        Channel::DongleLocal => match command {
            0x80 => "dongle device record",
            0x81 => "dongle pair/bond",
            0x82 => "dongle factory reset",
            0x83 => "dongle firmware version",
            _ => "unknown dongle-local command",
        },
        Channel::HeadsetLighting => match command {
            0x00 => "lighting status",
            0x02 => "lighting enable",
            0x0F => "lighting write",
            _ => "unknown lighting command",
        },
        Channel::Headset | Channel::Dongle => match command {
            0x00 => "combined info",
            0x01 => "battery status",
            0x02 => "device MAC",
            0x03 => "enter bootloader",
            0x04 => "auto-off timer",
            0x06 => "onboard sound",
            0x07 => "prompt volume",
            0x08 => "reset device",
            0x0A => "enter pairing",
            0x0B => "connection mode",
            0xEF => "startup echo",
            _ => "unknown main-channel command",
        },
    }
}

/// Report sizes declared by one report ID in a HID report descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReportSize {
    pub report_id: u8,
    pub input_bits: u32,
    pub output_bits: u32,
}

impl ReportSize {
    pub const fn has_vendor_io(self) -> bool {
        self.input_bits == VENDOR_REPORT_BITS && self.output_bits == VENDOR_REPORT_BITS
    }
}

/// Does the descriptor contain the vendor usage page/usage pair
/// (`FF01:0001` or the Windows-synthesized `FF02:0002`)?
pub fn has_vendor_usage(descriptor: &[u8]) -> bool {
    descriptor
        .windows(VENDOR_DESCRIPTOR_PREFIX.len())
        .any(|window| {
            window == VENDOR_DESCRIPTOR_PREFIX || window == [0x06, 0x02, 0xFF, 0x09, 0x02]
        })
}

/// Aggregate input/output bit counts per report ID.
///
/// This parses HID short items only: report size, count, ID, push/pop and the
/// input/output main items. It is descriptor validation, not a usage decoder.
/// Malformed or truncated descriptors fail closed.
pub fn parse_report_sizes(descriptor: &[u8]) -> Result<Vec<ReportSize>, ProtocolError> {
    let mut position = 0usize;
    let mut report_id = 0u8;
    let mut report_size = 0u32;
    let mut report_count = 0u32;
    let mut stack: Vec<(u8, u32, u32)> = Vec::new();
    let mut sizes: Vec<ReportSize> = Vec::new();

    while position < descriptor.len() {
        let prefix = descriptor[position];
        position += 1;
        if prefix == 0xFE {
            if position + 2 > descriptor.len() {
                return Err(ProtocolError::MalformedHidDescriptor(
                    "truncated long item header",
                ));
            }
            let data_len = usize::from(descriptor[position + 1]);
            position += 2;
            if position + data_len > descriptor.len() {
                return Err(ProtocolError::MalformedHidDescriptor(
                    "truncated long item data",
                ));
            }
            position += data_len;
            continue;
        }
        let length = match prefix & 0x03 {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 4,
        };
        if position + length > descriptor.len() {
            return Err(ProtocolError::MalformedHidDescriptor(
                "truncated short item",
            ));
        }
        let raw = &descriptor[position..position + length];
        position += length;
        let value = raw.iter().enumerate().fold(0u32, |acc, (index, byte)| {
            acc | (u32::from(*byte) << (8 * index))
        });
        let kind = (prefix >> 2) & 0x03;
        let tag = prefix >> 4;
        match (kind, tag) {
            (1, 7) => report_size = value,
            (1, 8) => {
                if value == 0 || value > 0xFF {
                    return Err(ProtocolError::MalformedHidDescriptor(
                        "report ID outside 1..=255",
                    ));
                }
                report_id = value as u8;
            }
            (1, 9) => report_count = value,
            (1, 10) => stack.push((report_id, report_size, report_count)),
            (1, 11) => {
                let (id, size, count) = stack.pop().ok_or(
                    ProtocolError::MalformedHidDescriptor("global stack underflow"),
                )?;
                report_id = id;
                report_size = size;
                report_count = count;
            }
            (0, 8) | (0, 9) => {
                let bits = u64::from(report_size)
                    .checked_mul(u64::from(report_count))
                    .ok_or(ProtocolError::MalformedHidDescriptor(
                        "report size overflow",
                    ))?;
                if bits > u64::from(u32::MAX) {
                    return Err(ProtocolError::MalformedHidDescriptor(
                        "report size overflow",
                    ));
                }
                let bits = bits as u32;
                let index = sizes.iter().position(|entry| entry.report_id == report_id);
                let entry = match index {
                    Some(index) => &mut sizes[index],
                    None => {
                        sizes.push(ReportSize {
                            report_id,
                            input_bits: 0,
                            output_bits: 0,
                        });
                        sizes.last_mut().expect("just pushed")
                    }
                };
                if tag == 8 {
                    entry.input_bits = entry.input_bits.saturating_add(bits);
                } else {
                    entry.output_bits = entry.output_bits.saturating_add(bits);
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(ProtocolError::MalformedHidDescriptor(
            "unbalanced global push/pop",
        ));
    }
    sizes.sort_by_key(|entry| entry.report_id);
    Ok(sizes)
}

/// Look up the report sizes of one report ID.
pub fn report_size(descriptor: &[u8], report_id: u8) -> Result<Option<ReportSize>, ProtocolError> {
    Ok(parse_report_sizes(descriptor)?
        .into_iter()
        .find(|entry| entry.report_id == report_id))
}

/// Does the descriptor expose the expected 63-byte IN and OUT report for the
/// channel's report ID? This is the descriptor proof used before opening a path.
pub fn descriptor_exposes_channel(
    descriptor: &[u8],
    channel: Channel,
) -> Result<bool, ProtocolError> {
    if !has_vendor_usage(descriptor) {
        return Ok(false);
    }
    Ok(report_size(descriptor, channel.report_id())?.is_some_and(ReportSize::has_vendor_io))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbound_lighting_command_only_replies_are_valid() {
        for command in [0x01, 0x0F] {
            let frame = decode(&[0xED, 0x35, 0xBB, 0x01, command]).unwrap();
            assert_eq!(frame.command(), command);
            assert!(frame.payload().is_empty());
        }
        // The inbound exception must not relax the outbound allowlist.
        assert!(Frame::new(Channel::HeadsetLighting, 0x01, vec![]).is_err());
    }

    #[test]
    fn lighting_ack_accepts_command_only_or_zero_but_not_failure() {
        let empty = decode(&[0xED, 0x35, 0xBB, 0x01, 0x0F]).unwrap();
        assert!(decode_ack(&empty).unwrap().is_success());
        let success = decode(&[0xED, 0x35, 0xBB, 0x02, 0x0F, 0x00]).unwrap();
        assert!(decode_ack(&success).unwrap().is_success());
        let failure = decode(&[0xED, 0x35, 0xBB, 0x02, 0x0F, 0x01]).unwrap();
        assert!(!decode_ack(&failure).unwrap().is_success());
        let mut padded = [0xFF; REPORT_SIZE];
        padded[..5].copy_from_slice(&[0xED, 0x35, 0xBB, 0x01, 0x0F]);
        assert!(decode_ack(&decode(&padded).unwrap()).unwrap().is_success());
    }

    #[test]
    fn short_reads_must_cover_the_declared_length() {
        assert!(matches!(
            decode(&[0xE0, 0x35, 0xBB, 0x0A, 0x00, 0x01]),
            Err(ProtocolError::TruncatedReport {
                needed: 14,
                available: 6
            })
        ));
        assert!(matches!(
            decode(&[0xED, 0x35, 0xBB, 0x02, 0x0F]),
            Err(ProtocolError::TruncatedReport {
                needed: 6,
                available: 5
            })
        ));
    }

    fn hex(text: &str) -> Vec<u8> {
        text.split_whitespace()
            .map(|byte| u8::from_str_radix(byte, 16).expect("hex byte"))
            .collect()
    }

    fn report_hex(frame: &Frame) -> String {
        frame
            .encode()
            .expect("encode")
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn headset_info_request_is_e0_35bb_01_00() {
        let frame = MainRequest::CombinedInfo.frame(DeviceRole::Headset);
        let encoded = frame.encode().expect("encode");
        assert_eq!(encoded[..5], [0xE0, 0x35, 0xBB, 0x01, 0x00]);
        assert!(encoded[5..].iter().all(|&byte| byte == 0));
        assert_eq!(encoded.len(), REPORT_SIZE);
    }

    #[test]
    fn dongle_local_version_request_matches_firmware_shape() {
        let frame = LocalRequest::DongleVersion.frame();
        let encoded = frame.encode().expect("encode");
        assert_eq!(encoded[..5], [0x02, 0xAA, 0x55, 0x01, 0x83]);
        assert!(encoded[5..].iter().all(|&byte| byte == 0));
    }

    #[test]
    fn dongle_local_reply_decodes_version() {
        let raw = hex("02 55 AA 08 83 56 31 2E 30 2E 38 00");
        let frame = decode(&raw).expect("decode");
        assert_eq!(frame.channel(), Channel::DongleLocal);
        assert_eq!(frame.command(), 0x83);
        let version = decode_dongle_version(&frame).expect("version");
        assert_eq!(version.to_string(), "V1.0.8");
        assert_eq!(version.version(), FirmwareVersion::new(1, 0, 8));
    }

    #[test]
    fn prefixed_dongle_reply_decodes() {
        let raw = hex("02 D1 35 BB 0A 00 00 64 02 01 01 04 01 00 08");
        let frame = decode(&raw).expect("decode");
        assert_eq!(frame.channel(), Channel::Dongle);
        let info = decode_combined_info(&frame).expect("info");
        assert_eq!(info.headset_firmware.to_string(), "1.1.4");
        assert_eq!(info.dongle_firmware.to_string(), "1.0.8");
    }

    #[test]
    fn prefixed_dongle_request_encoding() {
        let frame = MainRequest::CombinedInfo.frame(DeviceRole::Dongle);
        let encoded = frame.encode_prefixed_dongle().expect("encode");
        assert_eq!(
            encoded[..6],
            [0x02, 0xD0, 0x35, 0xBB, 0x01, 0x00],
            "prefix, length, command"
        );
        let decoded = decode(&encoded).expect("decode prefixed");
        assert_eq!(decoded, frame);
    }

    #[test]
    fn combined_info_matches_live_capture_values() {
        let raw = hex("E0 35 BB 0A 00 00 64 02 01 01 04 01 00 08");
        let frame = decode(&raw).expect("decode");
        let info = decode_combined_info(&frame).expect("info");
        assert_eq!(info.channel, Channel::Headset);
        assert!(!info.rf_connected());
        assert_eq!(info.battery_percent(), 100);
        assert_eq!(info.status.power_raw, 2);
        assert_eq!(info.headset_firmware.to_string(), "1.1.4");
        assert_eq!(info.dongle_firmware.to_string(), "1.0.8");
    }

    #[test]
    fn invalid_battery_percent_is_not_a_full_battery() {
        let mut payload = vec![1u8, 200, 3, 1, 1, 4, 1, 0, 8];
        let frame = Frame::new(Channel::Dongle, 0x00, payload.clone()).expect("frame");
        assert!(decode_combined_info(&frame).is_err());
        assert!(decode_wireless_status(&frame).is_err());
        let status = WirelessStatus::new(true, 200, 3);
        assert_eq!(status.battery_raw, 200);
        assert_eq!(status.battery_percent, 200);
        let battery = Frame::new(Channel::Headset, 0x01, vec![200, 3]).unwrap();
        assert!(decode_battery_status(&battery).is_err());
        payload[1] = 37;
        let frame = Frame::new(Channel::Dongle, 0x00, payload).expect("frame");
        assert_eq!(
            decode_wireless_status(&frame)
                .expect("status")
                .battery_percent,
            37
        );
    }

    #[test]
    fn headset_firmware_accepts_both_request_shapes() {
        let info = decode(&hex("E0 35 BB 0A 00 00 64 02 01 01 04 01 00 08")).expect("info");
        assert_eq!(
            decode_headset_firmware(&info).expect("version").to_string(),
            "1.1.4"
        );
        let dedicated = Frame::new(Channel::Dongle, 0x01, vec![1, 1, 4]).expect("frame");
        assert_eq!(
            decode_headset_firmware(&dedicated)
                .expect("version")
                .to_string(),
            "1.1.4"
        );
    }

    #[test]
    fn mac_format_and_unlinked_detection() {
        let frame = Frame::new(
            Channel::Dongle,
            0x02,
            vec![0xC8, 0x24, 0x78, 0x8D, 0x23, 0xD7],
        )
        .expect("frame");
        let mac = decode_mac(&frame).expect("mac");
        assert_eq!(mac.to_string(), "C8:24:78:8D:23:D7");
        assert_eq!(mac.state(), MacState::Assigned);

        let zero = Frame::new(Channel::Dongle, 0x02, [0u8; 6]).expect("frame");
        let mac = decode_mac(&zero).expect("mac");
        assert!(mac.is_unlinked());
        assert_eq!(mac.state(), MacState::Unlinked);
        assert_eq!(mac.to_string(), "00:00:00:00:00:00");
    }

    #[test]
    fn sound_gate_and_mode_values() {
        let off = MainRequest::SetSound(SoundControl::Gate(OnboardSoundGate::Off))
            .frame(DeviceRole::Headset);
        assert_eq!(off.payload(), &[0x00]);
        let on = MainRequest::SetSound(SoundControl::Gate(OnboardSoundGate::On))
            .frame(DeviceRole::Headset);
        assert_eq!(on.payload(), &[0x01]);
        let balanced = MainRequest::SetSound(SoundControl::Mode(SoundMode::Balanced))
            .frame(DeviceRole::Headset);
        assert_eq!(balanced.payload(), &[0x02]);
        let fps =
            MainRequest::SetSound(SoundControl::Mode(SoundMode::Fps)).frame(DeviceRole::Headset);
        assert_eq!(fps.payload(), &[0x03]);
        assert_eq!(report_hex(&fps).split(' ').nth(4), Some("06"));
        assert_eq!(report_hex(&fps).split(' ').nth(5), Some("03"));
    }

    #[test]
    fn prompt_volume_and_auto_off_validate() {
        assert!(PromptVolume::new(15).is_ok());
        assert!(PromptVolume::new(16).is_err());
        let volume = MainRequest::SetPromptVolume(PromptVolume::new(7).expect("volume"))
            .frame(DeviceRole::Headset);
        assert_eq!(volume.command(), 0x07);
        assert_eq!(volume.payload(), &[7]);

        for minutes in AutoOffTimer::OFFERED_MINUTES {
            let timer = AutoOffTimer::from_minutes(minutes).expect("offered value");
            assert_eq!(timer.minutes(), minutes);
        }
        assert!(AutoOffTimer::from_minutes(45).is_err());
    }

    #[test]
    fn dongle_local_channel_rejects_other_commands() {
        assert!(Frame::new(Channel::DongleLocal, 0x01, Vec::new()).is_err());
        assert!(Frame::new(Channel::DongleLocal, 0x80, Vec::new()).is_ok());
    }

    #[test]
    fn typed_requests_are_valid_and_routed_by_type() {
        let write = LightingWrite::new(LightingMode::Palette, 8, 9, [0, 0xFF, 0xFF])
            .expect("lighting write");
        let main = [
            MainRequest::CombinedInfo,
            MainRequest::Battery,
            MainRequest::MacAddress,
            MainRequest::EnterUboot,
            MainRequest::SetAutoOff(AutoOffTimer::Disabled),
            MainRequest::SetSound(SoundControl::Mode(SoundMode::Fps)),
            MainRequest::SetPromptVolume(PromptVolume::new(15).expect("volume")),
            MainRequest::Reset(ResetScope::FactoryDefaults),
            MainRequest::EnterPairing,
            MainRequest::SetConnectionMode(ConnectionMode::Bluetooth),
        ];
        let requests = main
            .iter()
            .flat_map(|&r| {
                [
                    Request::Main(DeviceRole::Headset, r),
                    Request::Main(DeviceRole::Dongle, r),
                ]
            })
            .chain(
                [
                    LightingRequest::GetLighting,
                    LightingRequest::SetLightingEnabled(true),
                    LightingRequest::SetLighting(write),
                ]
                .map(Request::from),
            )
            .chain(
                [
                    LocalRequest::DongleVersion,
                    LocalRequest::DongleRecord,
                    LocalRequest::DongleFactoryReset,
                ]
                .map(Request::from),
            );
        for request in requests {
            let frame = request.frame();
            assert_eq!(frame.channel(), request.channel(), "{request:?}");
            assert_eq!(frame.command(), request.command(), "{request:?}");
            assert_eq!(
                Frame::new(frame.channel(), frame.command(), frame.payload().to_vec()),
                Ok(frame.clone()),
                "{request:?}"
            );
            assert!(frame.encode().is_ok(), "{request:?}");
        }
        assert_eq!(
            MainRequest::CombinedInfo
                .frame(DeviceRole::Dongle)
                .channel(),
            Channel::Dongle
        );
        assert!(Request::from(LocalRequest::DongleFactoryReset).is_disruptive());
        assert!(!Request::from(LightingRequest::SetLighting(write)).is_disruptive());
    }

    #[test]
    fn ed_lighting_can_never_target_the_dongle() {
        // `LightingRequest::frame` takes no channel; the raw constructor
        // still rejects a main-channel `ED` opcode.
        let write = LightingWrite::new(LightingMode::Palette, 8, 9, [0, 0xFF, 0xFF])
            .expect("lighting write");
        assert!(Frame::new(Channel::Dongle, 0xED, Vec::new()).is_err());
        assert!(Frame::new(Channel::Headset, 0xED, Vec::new()).is_err());
        let frame = LightingRequest::SetLighting(write).frame();
        assert_eq!(frame.channel().report_id(), LIGHTING_REPORT_ID);
    }

    #[test]
    fn tested_lighting_write_matches_capture() {
        let write =
            LightingWrite::new(LightingMode::Palette, 8, 9, [0x00, 0xFF, 0xFF]).expect("write");
        let frame = LightingRequest::SetLighting(write).frame();
        let encoded = frame.encode().expect("encode");
        assert_eq!(
            encoded[..11],
            [0xED, 0x35, 0xBB, 0x08, 0x0F, 0x02, 0x08, 0x09, 0x00, 0x00, 0xFF]
        );
        assert_eq!(encoded[11], 0xFF);
    }

    #[test]
    fn lighting_status_decodes_both_layouts() {
        let direct = decode(&hex("ED 35 BB 09 00 01 02 08 0A 00 00 FF FF")).expect("direct");
        let state = decode_lighting_state(&direct).expect("state");
        assert!(state.enabled);
        assert_eq!(state.mode, LightingMode::Palette);
        assert_eq!(state.speed, 8);
        assert_eq!(state.brightness_percent(), 100);
        assert_eq!(state.components, [0x00, 0xFF, 0xFF]);
        assert_eq!(state.layout, LightingLayout::DirectEightByte);

        let compact = decode(&hex("ED 35 BB 08 00 01 02 08 0A 00 FF FF")).expect("compact");
        let state = decode_lighting_state(&compact).expect("state");
        assert_eq!(state.layout, LightingLayout::CompactRfSevenByte);
        assert_eq!(state.components, [0x00, 0xFF, 0xFF]);
    }

    #[test]
    fn dongle_record_decodes_status_and_raw_bytes() {
        let mut payload = vec![0x01];
        payload.extend_from_slice(&[0u8; 16]);
        let frame = Frame::new(Channel::DongleLocal, 0x80, payload).expect("frame");
        let record = decode_dongle_record(&frame).expect("record");
        assert_eq!(record.status, 1);
        assert!(record.is_uninitialized());
        assert_eq!(record.record_hex(), "00000000000000000000000000000000");
    }

    #[test]
    fn windows_synthesized_descriptor_reports_63_byte_io() {
        let descriptor = hex(
            "06 02 FF 09 02 A1 01 85 E0 09 03 15 00 26 FF 00 75 08 95 3F 81 00 \
             09 04 15 00 26 FF 00 75 08 95 3F 91 00 C0",
        );
        let sizes = parse_report_sizes(&descriptor).expect("descriptor");
        assert_eq!(
            sizes,
            vec![ReportSize {
                report_id: 0xE0,
                input_bits: VENDOR_REPORT_BITS,
                output_bits: VENDOR_REPORT_BITS,
            }]
        );
        assert!(has_vendor_usage(&descriptor));
        assert!(descriptor_exposes_channel(&descriptor, Channel::Headset).expect("check"));
    }

    #[test]
    fn vendor_descriptor_parses_and_exposes_channels() {
        let descriptor = hex(
            "06 01 FF 09 01 A1 01 85 02 09 03 15 00 26 FF 00 75 08 95 3F 81 00 \
             09 04 15 00 26 FF 00 75 08 95 3F 91 00 C0",
        );
        assert!(has_vendor_usage(&descriptor));
        let size = report_size(&descriptor, 0x02).expect("parse").expect("02");
        assert!(size.has_vendor_io());
        assert!(descriptor_exposes_channel(&descriptor, Channel::DongleLocal).expect("check"));
        assert!(!descriptor_exposes_channel(&descriptor, Channel::Dongle).expect("check"));
    }

    #[test]
    fn malformed_descriptor_fails_closed() {
        assert!(parse_report_sizes(&[0x06, 0x01]).is_err());
        assert!(
            parse_report_sizes(&[0x0B, 0x00]).is_err(),
            "global pop underflow"
        );
        assert!(
            parse_report_sizes(&[0xA4, 0x00]).is_err(),
            "unbalanced push is rejected"
        );
        assert!(parse_report_sizes(&[0xB4]).is_err(), "global pop underflow");
    }

    #[test]
    fn frame_decoding_rejects_bad_length_and_truncation() {
        assert!(decode(&[0xE0, 0x35, 0xBB, 0x00, 0x00]).is_err());
        assert!(decode(&hex("E0 35 BB 0A 00 00 64")).is_err());
        assert!(decode(&hex("E0 35 BB 01 00 00")).is_ok());
        assert!(decode(&hex("E0 34 BB 01 00")).is_err());
        // Wire decoding is separate from outbound command authorization.
        assert!(decode(&hex("02 55 AA 01 84")).is_ok());
        assert!(Frame::new(Channel::DongleLocal, 0x84, vec![]).is_err());
        assert!(decode(&hex("02 D0 35 BC 01 00")).is_err());
    }

    #[test]
    fn report_ids_map_back_to_physical_channels() {
        assert_eq!(
            channel_for_report_id(DeviceRole::Headset, HEADSET_REPORT_ID),
            Some(Channel::Headset)
        );
        assert_eq!(
            channel_for_report_id(DeviceRole::Headset, LIGHTING_REPORT_ID),
            Some(Channel::HeadsetLighting)
        );
        assert_eq!(
            channel_for_report_id(DeviceRole::Dongle, DONGLE_REPORT_ID),
            Some(Channel::Dongle)
        );
        assert_eq!(
            channel_for_report_id(DeviceRole::Dongle, DONGLE_LOCAL_REPORT_ID),
            Some(Channel::DongleLocal)
        );
        assert_eq!(
            channel_for_report_id(DeviceRole::Headset, DONGLE_LOCAL_REPORT_ID),
            None
        );
    }

    #[test]
    fn reply_matching_uses_channel_and_command() {
        let request = MainRequest::CombinedInfo.frame(DeviceRole::Dongle);
        let reply = Frame::new(Channel::Dongle, 0x00, vec![0u8; 9]).expect("reply");
        assert!(reply.is_reply_to(&request));
        let wrong = Frame::new(Channel::Headset, 0x00, vec![0u8; 9]).expect("reply");
        assert!(!wrong.is_reply_to(&request));
        let wrong_command = Frame::new(Channel::Dongle, 0x02, vec![0u8; 6]).expect("reply");
        assert!(!wrong_command.is_reply_to(&request));
    }

    #[test]
    fn ack_zero_is_delivery_only() {
        let frame = decode(&hex("E0 35 BB 02 07 00")).expect("decode");
        let ack = decode_ack(&frame).expect("ack");
        assert!(ack.is_success());
        assert!(ack.extra.is_empty());
        let rejected = decode(&hex("E0 35 BB 02 07 01")).expect("decode");
        assert!(!decode_ack(&rejected).expect("ack").is_success());
        let empty = Frame::new(Channel::Headset, 0x07, Vec::new()).expect("frame");
        assert!(decode_ack(&empty).is_err());
    }
}
