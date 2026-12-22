//! EDIFIER v2 Bluetooth control protocol for the HECATE G3 Wireless headset.
//!
//! The same frame travels over the vendor RFCOMM service
//! (`edf00000-edfe-dfed-fedf-edfedfedfedf`, channel 10 in the tested image) and
//! over BLE GATT notifications. `docs/protocol/edifier-bluetooth-protocol.md`
//! is the wire specification; this module is its executable form.
//!
//! Frame layout:
//!
//! ```text
//! AA|BB|CC  EC  command  length(2, big endian)  payload  checksum(1)
//! ```
//!
//! The checksum is the sum of every preceding byte modulo 256. Requests start
//! with `AA`; replies use `BB`, and setters also answer with `CC`. Total length
//! is `payload + 6`.
//!
//! This is a pure codec: no I/O, every length bounded, every checksum verified.
//! A reply, an acknowledgement or a successful write is delivery evidence only.
//! A reversible change is established by the matching readback decoder
//! ([decode_prompt_volume], [decode_scene_mode], [decode_eq_preset],
//! [decode_custom_eq], [decode_shutdown_timer], [decode_gesture_mapping],
//! [decode_device_name]).

use std::fmt;

use crate::common::{off_timer_minutes_u16, AddressError, RangeError};
pub use crate::common::{FirmwareVersion, MacAddress, PromptVolume};

/// Application code of the v2 control protocol.
pub const APPLICATION_CODE: u8 = 0xEC;
/// Header of a host request.
pub const REQUEST_HEADER: u8 = 0xAA;
/// Header of a query reply.
pub const REPLY_HEADER: u8 = 0xBB;
/// Header of a setter acknowledgement.
pub const ACK_HEADER: u8 = 0xCC;
/// Headers the headset uses for replies and acknowledgements.
pub const REPLY_HEADERS: [u8; 2] = [REPLY_HEADER, ACK_HEADER];
/// Every header byte, used for stream resynchronisation.
pub const HEADER_BYTES: [u8; 3] = [REQUEST_HEADER, REPLY_HEADER, ACK_HEADER];
/// Header, application code, command and the two length bytes.
pub const PREAMBLE_LEN: usize = 5;
/// Bytes around the payload: [PREAMBLE_LEN] plus the checksum.
pub const FRAME_OVERHEAD: usize = PREAMBLE_LEN + 1;
/// Largest payload this implementation accepts or emits.
///
/// The widest verified payload is 37 bytes (custom EQ with a preset suffix);
/// device names are limited to 30 bytes and the bulk EQ frame to 58.
pub const MAX_PAYLOAD: usize = 64;
/// Largest complete frame.
pub const MAX_FRAME: usize = MAX_PAYLOAD + FRAME_OVERHEAD;
/// RFCOMM channel of the vendor service in the tested image.
///
/// Resolve the channel through SDP where the host can; channel 10 is the
/// documented value for this product, not a universal constant.
pub const DEFAULT_RFCOMM_CHANNEL: u8 = 10;

/// Classic vendor service UUID (`JL_SPP` endpoint).
pub const VENDOR_CLASSIC_SERVICE_UUID: &str = "edf00000-edfe-dfed-fedf-edfedfedfedf";
/// [VENDOR_CLASSIC_SERVICE_UUID] in big-endian SDP byte order.
pub const VENDOR_CLASSIC_SERVICE_UUID_BYTES: [u8; 16] = [
    0xED, 0xF0, 0x00, 0x00, 0xED, 0xFE, 0xDF, 0xED, 0xFE, 0xDF, 0xED, 0xFE, 0xDF, 0xED, 0xFE, 0xDF,
];
/// BLE discovery UUID carried in the advertisement.
pub const BLE_DISCOVERY_UUID: &str = "00004103-0000-1000-8000-00805f9b34fb";
/// BLE primary service UUID.
pub const BLE_SERVICE_UUID: &str = "48094103-1a48-11e9-ab14-d663bd873d93";
/// BLE read/notify characteristic: replies arrive as notifications.
pub const BLE_READ_NOTIFY_UUID: &str = "48090001-1a48-11e9-ab14-d663bd873d93";
/// BLE write characteristic: requests are written here.
pub const BLE_WRITE_UUID: &str = "48090002-1a48-11e9-ab14-d663bd873d93";
/// Advertising name of the BLE endpoint, which has a different address from
/// the Classic endpoint.
pub const BLE_ADVERTISED_NAME: &str = "EDIFIER BLE";
/// Manufacturer-data key carrying the Classic address in display order.
pub const BLE_MANUFACTURER_ID: u16 = 0x07E0;
/// ATT handle of the primary service declaration.
pub const BLE_SERVICE_HANDLE: u16 = 4;
/// ATT value handle of the read/notify characteristic.
pub const BLE_NOTIFY_VALUE_HANDLE: u16 = 6;
/// ATT handle of the client characteristic configuration descriptor.
pub const BLE_CCCD_HANDLE: u16 = 7;
/// ATT value handle of the write characteristic.
pub const BLE_WRITE_VALUE_HANDLE: u16 = 9;

/// Longest device name the rename variant 5 accepts, in UTF-8 bytes.
pub const DEVICE_NAME_LIMIT: usize = 30;
/// Highest prompt-volume level.
pub const MAX_PROMPT_VOLUME: u8 = PromptVolume::MAX_LEVEL;
/// Group byte of the scene-mode setter and getter reply.
pub const SCENE_GROUP: u8 = 0x10;
/// Group byte of the input-source setter and getter reply.
pub const INPUT_GROUP: u8 = 0x14;
/// Group byte of the onboard EQ selection.
pub const EQ_GROUP: u8 = 0x21;
/// Group byte of the timed-shutdown option list.
pub const TIMED_SHUTDOWN_GROUP: u8 = 0x01;

/// Band frequencies of the onboard four-band EQ, in Hz.
pub const EQ_BAND_FREQUENCIES_HZ: [u16; 4] = [100, 500, 2_000, 8_000];
/// Filter-type byte the firmware reports in an onboard EQ record.
pub const EQ_FILTER_TYPE_READBACK: u8 = 0x02;
/// Reserved byte the app writes in a single-band (0x44) record.
pub const EQ_SINGLE_BAND_FILTER_RESERVED: u8 = 0x00;
/// Encoded gain of a neutral band.
pub const EQ_GAIN_NEUTRAL_ENCODED: u8 = 0x06;
/// Offset between the dB value and the encoded gain byte.
pub const EQ_GAIN_ENCODING_OFFSET: i16 = 6;
/// Q byte the app sends with a single-band write.
pub const EQ_DEFAULT_Q: u8 = 0x07;
/// Custom-EQ format index the getter reports.
pub const CUSTOM_EQ_FORMAT: u8 = 0x06;
/// Number of onboard custom-EQ bands.
pub const CUSTOM_EQ_BANDS: usize = 4;
/// Bytes of one custom-EQ record.
pub const CUSTOM_EQ_RECORD_LEN: usize = 6;
/// Bytes of a complete four-band record block.
pub const CUSTOM_EQ_RECORDS_LEN: usize = CUSTOM_EQ_BANDS * CUSTOM_EQ_RECORD_LEN;

/// Timed-shutdown choices advertised by option group 1, in minutes.
pub const SHUTDOWN_TIMER_OPTIONS: [u16; 6] = off_timer_minutes_u16();

/// Sum of every preceding frame byte, modulo 256.
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte))
}

/// `true` for a byte that can start a frame.
pub fn is_header(byte: u8) -> bool {
    HEADER_BYTES.contains(&byte)
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Protocol failure. Transports keep this type distinct so the caller can tell
/// a malformed reply from a missing device.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    /// Fewer than [FRAME_OVERHEAD] bytes were offered to [Frame::decode].
    #[error("frame of {len} bytes is shorter than {min}", min = FRAME_OVERHEAD)]
    FrameTooShort { len: usize },
    /// A byte outside [HEADER_BYTES] was presented as a frame header.
    #[error("unknown frame header {0:#04x}")]
    UnknownHeader(u8),
    /// Application code other than [APPLICATION_CODE].
    #[error("application code {0:#04x} is not {code:#04x}", code = APPLICATION_CODE)]
    UnexpectedApplicationCode(u8),
    /// Declared payload length exceeds [MAX_PAYLOAD].
    #[error("payload of {len} bytes exceeds {max}", max = MAX_PAYLOAD)]
    PayloadTooLarge { len: usize },
    /// Declared length does not match the bytes offered to [Frame::decode].
    #[error("declared length {declared} does not match {actual} bytes")]
    LengthMismatch { declared: usize, actual: usize },
    /// Additive checksum did not match.
    #[error("checksum {declared:#04x} does not match computed {computed:#04x}")]
    ChecksumMismatch { declared: u8, computed: u8 },
    /// A decoder was handed a frame for another command.
    #[error("expected command {expected}, got {actual}")]
    WrongCommand { expected: Command, actual: Command },
    /// Payload length is outside the shape of the command.
    #[error("{command} payload of {len} bytes is not documented")]
    UnexpectedPayloadLength { command: Command, len: usize },
    /// A byte field is outside its documented range.
    #[error("{field} value {value:#04x} is outside its range")]
    InvalidValue { field: &'static str, value: u8 },
    /// A name payload is not valid UTF-8.
    #[error("name payload is not valid UTF-8")]
    InvalidUtf8,
    /// A name exceeds [DEVICE_NAME_LIMIT].
    #[error("name of {len} bytes exceeds {max} bytes")]
    NameTooLong { len: usize, max: usize },
    /// A Bluetooth address could not be parsed.
    #[error("invalid Bluetooth address {0:?}")]
    InvalidAddress(String),
    /// The request combination is not defined by the specification.
    #[error("unsupported {0}")]
    Unsupported(&'static str),
}

impl From<RangeError> for ProtocolError {
    fn from(error: RangeError) -> Self {
        Self::InvalidValue {
            field: error.field,
            value: error.value,
        }
    }
}

impl From<AddressError> for ProtocolError {
    fn from(error: AddressError) -> Self {
        Self::InvalidAddress(error.0)
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// One-byte command selector.
///
/// A newtype rather than an enum: the headset may answer with codes this
/// version does not name, and those frames must remain representable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Command(pub u8);

impl Command {
    pub const FIRMWARE_VERSION: Self = Self(0xC6);
    pub const BATTERY_LEVEL: Self = Self(0xD0);
    pub const CLASSIC_MAC: Self = Self(0xC8);
    pub const DEVICE_NAME: Self = Self(0xC9);
    pub const RENAME: Self = Self(0xCA);
    pub const CAPABILITIES: Self = Self(0xD8);
    pub const AUDIO_STATE: Self = Self(0xC3);
    pub const PROMPT_VOLUME: Self = Self(0x05);
    pub const SET_PROMPT_VOLUME: Self = Self(0x06);
    pub const SCENE_MODE: Self = Self(0x08);
    pub const SET_SCENE_MODE: Self = Self(0x09);
    pub const EQ_PRESET: Self = Self(0xD5);
    pub const SET_EQ_PRESET: Self = Self(0xC4);
    pub const CUSTOM_EQ: Self = Self(0x43);
    pub const CUSTOM_EQ_BAND: Self = Self(0x44);
    pub const CUSTOM_EQ_RESET: Self = Self(0x45);
    pub const CUSTOM_EQ_BULK: Self = Self(0x46);
    pub const CUSTOM_EQ_SUFFIX: Self = Self(0x47);
    pub const SHUTDOWN_TIMER: Self = Self(0xD3);
    pub const SET_SHUTDOWN_TIMER: Self = Self(0xD1);
    pub const CANCEL_SHUTDOWN_TIMER: Self = Self(0xD2);
    pub const GESTURE: Self = Self(0xF0);
    pub const SET_GESTURE: Self = Self(0xF1);
    pub const INPUT_SOURCE: Self = Self(0x61);
    pub const SET_INPUT_SOURCE: Self = Self(0x62);
    pub const DONGLE_BIND: Self = Self(0xBD);
    pub const DISCONNECT: Self = Self(0xCD);
    pub const REPAIR: Self = Self(0xCF);
    pub const FACTORY_RESET: Self = Self(0x07);
    pub const POWER_OFF: Self = Self(0xCE);

    /// Selector byte.
    pub const fn byte(self) -> u8 {
        self.0
    }

    /// Stable name used in diagnostics.
    pub fn name(self) -> &'static str {
        match self.0 {
            0xC6 => "firmware version",
            0xD0 => "battery level",
            0xC8 => "classic address",
            0xC9 => "device name",
            0xCA => "rename",
            0xD8 => "capabilities",
            0xC3 => "audio state",
            0x05 => "prompt volume",
            0x06 => "set prompt volume",
            0x08 => "scene mode",
            0x09 => "set scene mode",
            0xD5 => "eq preset",
            0xC4 => "set eq preset",
            0x43 => "custom eq",
            0x44 => "custom eq band",
            0x45 => "custom eq reset",
            0x46 => "custom eq bulk",
            0x47 => "custom eq suffix",
            0xD3 => "shutdown timer",
            0xD1 => "set shutdown timer",
            0xD2 => "cancel shutdown timer",
            0xF0 => "gesture mapping",
            0xF1 => "set gesture mapping",
            0x61 => "input source",
            0x62 => "set input source",
            0xBD => "dongle bind",
            0xCD => "disconnect",
            0xCF => "re-pair",
            0x07 => "factory reset",
            0xCE => "power off",
            _ => "unnamed command",
        }
    }

    /// Whether a reply is expected, optional, or never sent.
    pub fn reply_expectation(self) -> ReplyExpectation {
        match self.0 {
            0xBD | 0xCD | 0xCF | 0x07 | 0xCE => ReplyExpectation::None,
            0x06 | 0xCA | 0x09 | 0xC4 | 0x44 | 0x45 | 0x46 | 0x47 | 0xD1 | 0xD2 | 0xF1 | 0x62 => {
                ReplyExpectation::Optional
            }
            _ => ReplyExpectation::Required,
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#04x} ({})", self.0, self.name())
    }
}

/// Whether the headset answers a command at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyExpectation {
    /// A read or query; a missing reply is a failure.
    Required,
    /// A setter that may answer with `BB` or `CC`, or stay silent.
    Optional,
    /// A disruptive command that drops the link instead of answering.
    None,
}

// ---------------------------------------------------------------------------
// Frames
// ---------------------------------------------------------------------------

/// One decoded frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    header: u8,
    command: Command,
    payload: Vec<u8>,
}

impl Frame {
    /// Build a frame, checking the header and payload bound.
    pub fn new(header: u8, command: Command, payload: Vec<u8>) -> Result<Self, ProtocolError> {
        if !is_header(header) {
            return Err(ProtocolError::UnknownHeader(header));
        }
        if payload.len() > MAX_PAYLOAD {
            return Err(ProtocolError::PayloadTooLarge { len: payload.len() });
        }
        Ok(Self {
            header,
            command,
            payload,
        })
    }

    /// Build a host request.
    pub fn request(command: Command, payload: Vec<u8>) -> Result<Self, ProtocolError> {
        Self::new(REQUEST_HEADER, command, payload)
    }

    /// Header byte.
    pub fn header(&self) -> u8 {
        self.header
    }

    /// Command selector.
    pub fn command(&self) -> Command {
        self.command
    }

    /// Payload bytes.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Whether this frame is a host request.
    pub fn is_request(&self) -> bool {
        self.header == REQUEST_HEADER
    }

    /// Whether this frame is a headset reply or acknowledgement.
    pub fn is_reply(&self) -> bool {
        REPLY_HEADERS.contains(&self.header)
    }

    /// Whether this frame answers `request`.
    pub fn answers(&self, request: &Request) -> bool {
        self.is_reply() && self.command == request.command()
    }

    /// Encode header, command, big-endian length, payload and checksum.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.payload.len() > MAX_PAYLOAD {
            return Err(ProtocolError::PayloadTooLarge {
                len: self.payload.len(),
            });
        }
        let length = self.payload.len() as u16;
        let mut bytes = Vec::with_capacity(self.payload.len() + FRAME_OVERHEAD);
        bytes.extend_from_slice(&[
            self.header,
            APPLICATION_CODE,
            self.command.0,
            (length >> 8) as u8,
            (length & 0xFF) as u8,
        ]);
        bytes.extend_from_slice(&self.payload);
        let sum = checksum(&bytes);
        bytes.push(sum);
        Ok(bytes)
    }

    /// Decode exactly one complete frame.
    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < FRAME_OVERHEAD {
            return Err(ProtocolError::FrameTooShort { len: bytes.len() });
        }
        if !is_header(bytes[0]) {
            return Err(ProtocolError::UnknownHeader(bytes[0]));
        }
        if bytes[1] != APPLICATION_CODE {
            return Err(ProtocolError::UnexpectedApplicationCode(bytes[1]));
        }
        let declared = usize::from(u16::from_be_bytes([bytes[3], bytes[4]]));
        if declared > MAX_PAYLOAD {
            return Err(ProtocolError::PayloadTooLarge { len: declared });
        }
        let total = declared + FRAME_OVERHEAD;
        if total != bytes.len() {
            return Err(ProtocolError::LengthMismatch {
                declared: total,
                actual: bytes.len(),
            });
        }
        let declared = bytes[total - 1];
        let computed = checksum(&bytes[..total - 1]);
        if declared != computed {
            return Err(ProtocolError::ChecksumMismatch { declared, computed });
        }
        Ok(Self {
            header: bytes[0],
            command: Command(bytes[2]),
            payload: bytes[PREAMBLE_LEN..total - 1].to_vec(),
        })
    }
}

/// Encode a frame directly.
pub fn encode_frame(
    header: u8,
    command: Command,
    payload: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    Frame::new(header, command, payload.to_vec())?.encode()
}

/// Encode a host request directly.
pub fn encode_request(command: Command, payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    encode_frame(REQUEST_HEADER, command, payload)
}

// ---------------------------------------------------------------------------
// Stream parser
// ---------------------------------------------------------------------------

/// Incremental frame splitter for a byte stream.
///
/// RFCOMM and BLE notifications are streams, not messages: one read may carry a
/// partial frame or several frames. The parser buffers at most [MAX_FRAME]
/// bytes of an incomplete frame, drops leading bytes until a header and
/// application code line up, and then waits for the declared length. A frame is
/// only emitted once its checksum matches. Complete frames stay buffered until
/// they are drained, so a read that carries several frames loses none of them.
#[derive(Debug, Default)]
pub struct FrameStreamParser {
    buffer: std::collections::VecDeque<u8>,
    discarded: usize,
}

impl FrameStreamParser {
    /// Empty parser.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append received bytes.
    ///
    /// Bytes that cannot start a frame are dropped. Data that begins a
    /// plausible frame is retained even when it carries several frames, so call
    /// [Self::next_frame] to drain what is buffered.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend(bytes.iter().copied());
        // Keep the public borrowed slice contiguous; front removals do not
        // disturb this invariant.
        self.buffer.make_contiguous();
        self.resync();
        self.trim_garbage();
    }

    /// Bytes currently buffered.
    pub fn buffered(&self) -> &[u8] {
        self.buffer.as_slices().0
    }

    /// Number of bytes dropped while resynchronising.
    pub fn discarded_bytes(&self) -> usize {
        self.discarded
    }

    /// Forget buffered and discarded bytes.
    pub fn clear(&mut self) {
        self.buffer.clear();
        self.discarded = 0;
    }

    /// Next complete frame, or `None` when more bytes are needed.
    ///
    /// A malformed length or checksum is reported once and the offending
    /// header byte is dropped, so the caller can log the event and keep
    /// reading. The stream stays bounded either way.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, ProtocolError> {
        self.resync();
        if self.buffer.len() < PREAMBLE_LEN {
            return Ok(None);
        }
        let declared = usize::from(u16::from_be_bytes([self.buffer[3], self.buffer[4]]));
        if declared > MAX_PAYLOAD {
            self.drop_front();
            return Err(ProtocolError::PayloadTooLarge { len: declared });
        }
        let total = declared + FRAME_OVERHEAD;
        if self.buffer.len() < total {
            return Ok(None);
        }
        let declared_sum = self.buffer[total - 1];
        let computed = checksum(&self.buffered()[..total - 1]);
        if declared_sum != computed {
            self.drop_front();
            return Err(ProtocolError::ChecksumMismatch {
                declared: declared_sum,
                computed,
            });
        }
        let bytes: Vec<u8> = self.buffer.drain(..total).collect();
        match Frame::decode(&bytes) {
            Ok(frame) => Ok(Some(frame)),
            Err(error) => {
                self.drop_front();
                Err(error)
            }
        }
    }

    fn drop_front(&mut self) {
        if !self.buffer.is_empty() {
            self.buffer.pop_front();
            self.discarded += 1;
        }
    }

    fn resync(&mut self) {
        while !self.buffer.is_empty() {
            let header_ok = is_header(self.buffer[0]);
            let code_ok = self.buffer.len() < 2 || self.buffer[1] == APPLICATION_CODE;
            if header_ok && code_ok {
                return;
            }
            self.drop_front();
        }
    }

    /// Drop leading bytes while no frame can start at the front of the buffer.
    fn trim_garbage(&mut self) {
        while self.buffer.len() > MAX_FRAME && !self.starts_with_frame() {
            self.drop_front();
        }
    }

    fn starts_with_frame(&self) -> bool {
        self.buffer.len() >= PREAMBLE_LEN
            && is_header(self.buffer[0])
            && self.buffer[1] == APPLICATION_CODE
            && usize::from(u16::from_be_bytes([self.buffer[3], self.buffer[4]])) <= MAX_PAYLOAD
    }
}

/// Split a whole buffer into frames.
pub fn parse_frames(bytes: &[u8]) -> Result<Vec<Frame>, ProtocolError> {
    let mut parser = FrameStreamParser::new();
    parser.push(bytes);
    let mut frames = Vec::new();
    while let Some(frame) = parser.next_frame()? {
        frames.push(frame);
    }
    Ok(frames)
}

// ---------------------------------------------------------------------------
// Value types
// ---------------------------------------------------------------------------

/// Battery percentage reported by the headset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct BatteryLevel(u8);

impl BatteryLevel {
    /// Percentage, rejected above 100.
    pub fn new(percent: u8) -> Result<Self, ProtocolError> {
        if percent > 100 {
            return Err(ProtocolError::InvalidValue {
                field: "battery percent",
                value: percent,
            });
        }
        Ok(Self(percent))
    }

    pub const fn percent(self) -> u8 {
        self.0
    }
}

impl fmt::Display for BatteryLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.0)
    }
}

impl TryFrom<u8> for BatteryLevel {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// Scene selection of option group [SCENE_GROUP].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum SceneMode {
    /// Balanced music scene.
    Balanced = 0x00,
    /// FPS game scene.
    Fps = 0x01,
}

impl SceneMode {
    /// Every documented selection, in selector order.
    pub const ALL: [Self; 2] = [Self::Balanced, Self::Fps];

    pub const fn byte(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for SceneMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Balanced => "Balanced",
            Self::Fps => "FPS",
        })
    }
}

impl TryFrom<u8> for SceneMode {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x00 => Ok(Self::Balanced),
            0x01 => Ok(Self::Fps),
            other => Err(ProtocolError::InvalidValue {
                field: "scene mode",
                value: other,
            }),
        }
    }
}

/// Onboard EQ selection of option group [EQ_GROUP].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum EqPreset {
    Pop = 0x00,
    Classical = 0x01,
    Rock = 0x02,
    Custom = 0x03,
}

impl EqPreset {
    /// Every documented selection, in selector order.
    pub const ALL: [Self; 4] = [Self::Pop, Self::Classical, Self::Rock, Self::Custom];

    pub const fn byte(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for EqPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pop => "Pop",
            Self::Classical => "Classical",
            Self::Rock => "Rock",
            Self::Custom => "Custom",
        })
    }
}

impl TryFrom<u8> for EqPreset {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x00 => Ok(Self::Pop),
            0x01 => Ok(Self::Classical),
            0x02 => Ok(Self::Rock),
            0x03 => Ok(Self::Custom),
            other => Err(ProtocolError::InvalidValue {
                field: "eq preset",
                value: other,
            }),
        }
    }
}

/// Onboard custom-EQ band, fixed to the documented centre frequencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum CustomEqBand {
    Hz100 = 0x00,
    Hz500 = 0x01,
    Hz2000 = 0x02,
    Hz8000 = 0x03,
}

impl CustomEqBand {
    /// Every band, in index order.
    pub const ALL: [Self; CUSTOM_EQ_BANDS] = [Self::Hz100, Self::Hz500, Self::Hz2000, Self::Hz8000];

    pub const fn index(self) -> u8 {
        self as u8
    }

    /// Fixed centre frequency of the band.
    pub const fn frequency_hz(self) -> u16 {
        EQ_BAND_FREQUENCIES_HZ[self as usize]
    }
}

impl fmt::Display for CustomEqBand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} Hz", self.frequency_hz())
    }
}

impl TryFrom<u8> for CustomEqBand {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x00 => Ok(Self::Hz100),
            0x01 => Ok(Self::Hz500),
            0x02 => Ok(Self::Hz2000),
            0x03 => Ok(Self::Hz8000),
            other => Err(ProtocolError::InvalidValue {
                field: "eq band",
                value: other,
            }),
        }
    }
}

/// Band gain, stored in dB and encoded as `db + 6` on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct EqGain(i16);

impl EqGain {
    /// Neutral gain, encoded `0x06`.
    pub const NEUTRAL: Self = Self(0);

    /// Gain from a signed dB value, rejected outside the encodable range.
    pub fn from_db(db: i16) -> Result<Self, ProtocolError> {
        let encoded = db.checked_add(EQ_GAIN_ENCODING_OFFSET);
        if !encoded.is_some_and(|value| (0..=i16::from(u8::MAX)).contains(&value)) {
            return Err(ProtocolError::InvalidValue {
                field: "eq gain",
                value: db.unsigned_abs().min(255) as u8,
            });
        }
        Ok(Self(db))
    }

    /// Gain from the encoded byte, which the firmware decodes as `byte - 6`.
    pub const fn from_encoded(byte: u8) -> Self {
        Self(byte as i16 - EQ_GAIN_ENCODING_OFFSET)
    }

    /// Gain in dB.
    pub const fn db(self) -> i16 {
        self.0
    }

    /// Encoded byte sent on the wire.
    pub const fn encoded(self) -> u8 {
        (self.0 + EQ_GAIN_ENCODING_OFFSET) as u8
    }
}

impl fmt::Display for EqGain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:+} dB", self.0)
    }
}

/// One four-band EQ record, six bytes on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomEqRecord {
    pub band: CustomEqBand,
    pub frequency_hz: u16,
    pub gain: EqGain,
    pub q: u8,
}

impl CustomEqRecord {
    /// Baseline record: documented centre frequency, neutral gain and the app's
    /// default Q byte.
    pub const fn baseline(band: CustomEqBand) -> Self {
        Self {
            band,
            frequency_hz: band.frequency_hz(),
            gain: EqGain::NEUTRAL,
            q: EQ_DEFAULT_Q,
        }
    }

    /// Encode the record as `band, filter type, frequency, gain, q`.
    pub const fn to_bytes(self) -> [u8; CUSTOM_EQ_RECORD_LEN] {
        let frequency = self.frequency_hz.to_be_bytes();
        [
            self.band.index(),
            EQ_FILTER_TYPE_READBACK,
            frequency[0],
            frequency[1],
            self.gain.encoded(),
            self.q,
        ]
    }

    /// Decode one readback record.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() != CUSTOM_EQ_RECORD_LEN {
            return Err(ProtocolError::UnexpectedPayloadLength {
                command: Command::CUSTOM_EQ,
                len: bytes.len(),
            });
        }
        let band = CustomEqBand::try_from(bytes[0])?;
        let frequency_hz = u16::from_be_bytes([bytes[2], bytes[3]]);
        Ok(Self {
            band,
            frequency_hz,
            gain: EqGain::from_encoded(bytes[4]),
            q: bytes[5],
        })
    }
}

impl Default for CustomEqRecord {
    fn default() -> Self {
        Self::baseline(CustomEqBand::Hz100)
    }
}

/// Four-band onboard EQ state, including the optional preset suffix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomEqSettings {
    /// Format index reported by the getter; [CUSTOM_EQ_FORMAT].
    pub format: u8,
    /// One record per band, in index order.
    pub records: [CustomEqRecord; CUSTOM_EQ_BANDS],
    /// Four opaque preset-ID bytes when the entry carries a suffix.
    ///
    /// The ID and the name travel together: a name without an ID is not sent,
    /// because the frame has no offset that could carry it alone.
    pub preset_id: Option<[u8; 4]>,
    /// UTF-8 preset name when the entry carries a suffix.
    pub name: Option<String>,
}

impl CustomEqSettings {
    /// Baseline four-band EQ from the recorded defaults.
    pub fn baseline() -> Self {
        Self {
            format: CUSTOM_EQ_FORMAT,
            records: [
                CustomEqRecord::baseline(CustomEqBand::Hz100),
                CustomEqRecord::baseline(CustomEqBand::Hz500),
                CustomEqRecord::baseline(CustomEqBand::Hz2000),
                CustomEqRecord::baseline(CustomEqBand::Hz8000),
            ],
            preset_id: None,
            name: None,
        }
    }

    /// The four records without the preset suffix.
    pub fn record_bytes(&self) -> [u8; CUSTOM_EQ_RECORDS_LEN] {
        let mut bytes = [0u8; CUSTOM_EQ_RECORDS_LEN];
        for (index, record) in self.records.iter().enumerate() {
            let offset = index * CUSTOM_EQ_RECORD_LEN;
            bytes[offset..offset + CUSTOM_EQ_RECORD_LEN].copy_from_slice(&record.to_bytes());
        }
        bytes
    }

    /// Whether the four records match, ignoring an absent readback suffix.
    pub fn bands_equal(&self, other: &Self) -> bool {
        self.records == other.records
    }

    /// Replace one band's gain and pin its documented centre frequency.
    pub fn with_band_gain(&self, band: CustomEqBand, gain: EqGain) -> Self {
        let mut next = self.clone();
        next.records[band.index() as usize] = CustomEqRecord {
            band,
            frequency_hz: band.frequency_hz(),
            gain,
            q: EQ_DEFAULT_Q,
        };
        next
    }
}

impl Default for CustomEqSettings {
    fn default() -> Self {
        Self::baseline()
    }
}

/// Timed-shutdown value: `0` means off, otherwise minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ShutdownTimer(u16);

impl ShutdownTimer {
    /// Timer disabled.
    pub const OFF: Self = Self(0);

    /// Build from minutes; `0` is off.
    pub const fn minutes(minutes: u16) -> Self {
        Self(minutes)
    }

    /// Timer length in minutes, `0` when off.
    pub const fn as_minutes(self) -> u16 {
        self.0
    }

    pub const fn is_off(self) -> bool {
        self.0 == 0
    }

    /// Whether the value appears in the advertised option group.
    pub fn is_advertised(self) -> bool {
        SHUTDOWN_TIMER_OPTIONS.contains(&self.0)
    }

    /// Advertised options in minutes.
    pub fn options() -> impl Iterator<Item = Self> {
        SHUTDOWN_TIMER_OPTIONS.into_iter().map(Self)
    }
}

impl fmt::Display for ShutdownTimer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            f.write_str("off")
        } else {
            write!(f, "{} min", self.0)
        }
    }
}

/// Configurable button gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Gesture {
    /// Short press, selector `0A`.
    SinglePress = 0x0A,
    /// Double press, selector `05`.
    DoublePress = 0x05,
    /// Triple press, selector `06`.
    TriplePress = 0x06,
}

impl Gesture {
    /// Every documented gesture, in selector order.
    pub const ALL: [Self; 3] = [Self::DoublePress, Self::TriplePress, Self::SinglePress];

    pub const fn byte(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for Gesture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SinglePress => "single press",
            Self::DoublePress => "double press",
            Self::TriplePress => "triple press",
        })
    }
}

impl TryFrom<u8> for Gesture {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x0A => Ok(Self::SinglePress),
            0x05 => Ok(Self::DoublePress),
            0x06 => Ok(Self::TriplePress),
            other => Err(ProtocolError::InvalidValue {
                field: "gesture",
                value: other,
            }),
        }
    }
}

/// Action bound to a gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum GestureAction {
    PlayPause = 0x01,
    ModeSwitch = 0x02,
    BatteryReport = 0x03,
}

impl GestureAction {
    /// Every documented action, in selector order.
    pub const ALL: [Self; 3] = [Self::PlayPause, Self::ModeSwitch, Self::BatteryReport];

    pub const fn byte(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for GestureAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PlayPause => "play/pause",
            Self::ModeSwitch => "mode switch",
            Self::BatteryReport => "battery report",
        })
    }
}

impl TryFrom<u8> for GestureAction {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::PlayPause),
            0x02 => Ok(Self::ModeSwitch),
            0x03 => Ok(Self::BatteryReport),
            other => Err(ProtocolError::InvalidValue {
                field: "gesture action",
                value: other,
            }),
        }
    }
}

/// Gesture-to-action assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GestureMapping {
    pub gesture: Gesture,
    pub action: GestureAction,
}

impl GestureMapping {
    pub const fn new(gesture: Gesture, action: GestureAction) -> Self {
        Self { gesture, action }
    }

    /// Two bytes: gesture selector, then action selector.
    pub const fn to_bytes(self) -> [u8; 2] {
        [self.gesture.byte(), self.action.byte()]
    }
}

impl fmt::Display for GestureMapping {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}", self.gesture, self.action)
    }
}

/// Input selection of option group [INPUT_GROUP].
///
/// [InputSource::Radio2G4] posts a deferred mode-toggle event: it is not an
/// idempotent "ensure RF" assignment, and the ACK precedes completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum InputSource {
    Bluetooth = 0x01,
    Radio2G4 = 0x02,
}

impl InputSource {
    /// Every documented selection, in selector order.
    pub const ALL: [Self; 2] = [Self::Bluetooth, Self::Radio2G4];

    pub const fn byte(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for InputSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bluetooth => "Bluetooth",
            Self::Radio2G4 => "2.4 GHz",
        })
    }
}

impl TryFrom<u8> for InputSource {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::Bluetooth),
            0x02 => Ok(Self::Radio2G4),
            other => Err(ProtocolError::InvalidValue {
                field: "input source",
                value: other,
            }),
        }
    }
}

/// `C3` audio-state code.
///
/// These are internal firmware values; the specification does not establish
/// playback or call labels for them. `0x03` is the fallback the getter returns
/// for the states outside the mapped window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AudioState(u8);

impl AudioState {
    pub const FALLBACK: Self = Self(0x03);
    /// Codes the traced getter can return.
    pub const KNOWN_CODES: [u8; 5] = [0x03, 0x04, 0x05, 0x06, 0x0D];

    pub const fn code(self) -> u8 {
        self.0
    }

    pub fn is_known(self) -> bool {
        Self::KNOWN_CODES.contains(&self.0)
    }
}

impl fmt::Display for AudioState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#04x}", self.0)
    }
}

/// `D8` capability vector.
///
/// Only the flags the specification decodes are exposed as booleans. Packed
/// fields keep their raw byte, because their bit meanings are not established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    bytes: Vec<u8>,
}

impl Capabilities {
    /// Smallest vector this decoder accepts.
    pub const MIN_LEN: usize = 26;

    /// Wrap a captured vector.
    pub fn new(bytes: Vec<u8>) -> Result<Self, ProtocolError> {
        if bytes.len() < Self::MIN_LEN {
            return Err(ProtocolError::UnexpectedPayloadLength {
                command: Command::CAPABILITIES,
                len: bytes.len(),
            });
        }
        Ok(Self { bytes })
    }

    /// Raw capability vector.
    pub fn raw(&self) -> &[u8] {
        &self.bytes
    }

    /// Zero-based byte, `None` outside the vector.
    pub fn byte(&self, index: usize) -> Option<u8> {
        self.bytes.get(index).copied()
    }

    fn flag(&self, index: usize) -> bool {
        self.byte(index) == Some(0x01)
    }

    /// Index 1: battery display.
    pub fn battery_display(&self) -> bool {
        self.flag(1)
    }

    /// Index 2: name query.
    pub fn name_query(&self) -> bool {
        self.flag(2)
    }

    /// Index 3: rename variant; `5` is the 30-byte form.
    pub fn name_variant(&self) -> u8 {
        self.byte(3).unwrap_or(0)
    }

    /// Index 4: address query.
    pub fn address_query(&self) -> bool {
        self.flag(4)
    }

    /// Index 5: firmware query.
    pub fn firmware_query(&self) -> bool {
        self.flag(5)
    }

    /// Index 6: disconnect UI.
    pub fn disconnect_ui(&self) -> bool {
        self.flag(6)
    }

    /// Index 7: re-pair UI.
    pub fn repair_ui(&self) -> bool {
        self.flag(7)
    }

    /// Index 8: no-audio-input automatic shutdown.
    pub fn no_input_auto_off(&self) -> bool {
        self.flag(8)
    }

    /// Index 9: timed-shutdown option group.
    pub fn timed_shutdown_group(&self) -> u8 {
        self.byte(9).unwrap_or(0)
    }

    /// Index 10: power off.
    pub fn power_off(&self) -> bool {
        self.flag(10)
    }

    /// Index 11: manual UI.
    pub fn manual_ui(&self) -> bool {
        self.flag(11)
    }

    /// Index 12: tap-reset and OTA capability bits.
    pub fn tap_reset_bits(&self) -> u8 {
        self.byte(12).unwrap_or(0)
    }

    /// Index 13: EQ option group, [EQ_GROUP] in the traced image.
    pub fn eq_group(&self) -> u8 {
        self.byte(13).unwrap_or(0)
    }

    /// Index 14: app skin selector.
    pub fn skin(&self) -> u8 {
        self.byte(14).unwrap_or(0)
    }

    /// Index 16: control layout; not the selector sent in `F0`.
    pub fn control_layout(&self) -> u8 {
        self.byte(16).unwrap_or(0)
    }

    /// Index 17: prompt-volume, reset and scene capability bits.
    pub fn prompt_scene_bits(&self) -> u8 {
        self.byte(17).unwrap_or(0)
    }

    /// Index 18: clear-pair and codec capability bits.
    pub fn pair_codec_bits(&self) -> u8 {
        self.byte(18).unwrap_or(0)
    }

    /// Index 19: input-source capability bits.
    pub fn input_source_bits(&self) -> u8 {
        self.byte(19).unwrap_or(0)
    }

    /// Index 25: dongle UI capability. Advertises a control, not a live link.
    pub fn dongle_ui(&self) -> u8 {
        self.byte(25).unwrap_or(0)
    }
}

/// Setter acknowledgement payload.
///
/// The payload is not uniform: some setters answer `01`, others echo the value
/// they were given. Neither form proves the setting took effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ack {
    payload: Vec<u8>,
}

impl Ack {
    pub fn new(payload: Vec<u8>) -> Self {
        Self { payload }
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Whether the payload is the tested success marker `01`.
    pub fn is_success_marker(&self) -> bool {
        self.payload == [0x01]
    }

    /// Whether the payload echoes the bytes that were sent.
    pub fn echoes(&self, sent: &[u8]) -> bool {
        self.payload == sent
    }
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// Every documented host request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    FirmwareVersion,
    BatteryLevel,
    ClassicMac,
    DeviceName,
    /// `CA` with a UTF-8 name of at most [DEVICE_NAME_LIMIT] bytes.
    Rename(String),
    Capabilities,
    AudioState,
    PromptVolume,
    SetPromptVolume(PromptVolume),
    SceneMode,
    SetSceneMode(SceneMode),
    EqPreset,
    SetEqPreset(EqPreset),
    CustomEq,
    /// `44`: one band at its documented centre frequency.
    SetCustomEqBand {
        band: CustomEqBand,
        gain: EqGain,
    },
    /// `46`: replace all four bands, optionally with the preset suffix.
    SetCustomEq(Box<CustomEqSettings>),
    /// `45`: restore the recorded default records.
    ResetCustomEq,
    /// `47`: four opaque preset-ID bytes followed by the UTF-8 name, which
    /// uses the same [DEVICE_NAME_LIMIT] as the rename variant. An empty name
    /// clears the suffix.
    SetCustomEqSuffix {
        preset_id: [u8; 4],
        name: String,
    },
    ShutdownTimer,
    /// `D1`: minutes big endian; `0` disables the timer.
    SetShutdownTimer(ShutdownTimer),
    CancelShutdownTimer,
    /// `F0`: one gesture selector.
    Gesture(Gesture),
    /// `F1`: gesture selector followed by action selector.
    SetGesture(GestureMapping),
    InputSource,
    SetInputSource(InputSource),
    BindDongle,
    Disconnect,
    Repair,
    FactoryReset,
    PowerOff,
}

impl Request {
    /// Command selector of the request.
    pub fn command(&self) -> Command {
        match self {
            Self::FirmwareVersion => Command::FIRMWARE_VERSION,
            Self::BatteryLevel => Command::BATTERY_LEVEL,
            Self::ClassicMac => Command::CLASSIC_MAC,
            Self::DeviceName => Command::DEVICE_NAME,
            Self::Rename(_) => Command::RENAME,
            Self::Capabilities => Command::CAPABILITIES,
            Self::AudioState => Command::AUDIO_STATE,
            Self::PromptVolume => Command::PROMPT_VOLUME,
            Self::SetPromptVolume(_) => Command::SET_PROMPT_VOLUME,
            Self::SceneMode => Command::SCENE_MODE,
            Self::SetSceneMode(_) => Command::SET_SCENE_MODE,
            Self::EqPreset => Command::EQ_PRESET,
            Self::SetEqPreset(_) => Command::SET_EQ_PRESET,
            Self::CustomEq => Command::CUSTOM_EQ,
            Self::SetCustomEqBand { .. } => Command::CUSTOM_EQ_BAND,
            Self::SetCustomEq(_) => Command::CUSTOM_EQ_BULK,
            Self::ResetCustomEq => Command::CUSTOM_EQ_RESET,
            Self::SetCustomEqSuffix { .. } => Command::CUSTOM_EQ_SUFFIX,
            Self::ShutdownTimer => Command::SHUTDOWN_TIMER,
            Self::SetShutdownTimer(_) => Command::SET_SHUTDOWN_TIMER,
            Self::CancelShutdownTimer => Command::CANCEL_SHUTDOWN_TIMER,
            Self::Gesture(_) => Command::GESTURE,
            Self::SetGesture(_) => Command::SET_GESTURE,
            Self::InputSource => Command::INPUT_SOURCE,
            Self::SetInputSource(_) => Command::SET_INPUT_SOURCE,
            Self::BindDongle => Command::DONGLE_BIND,
            Self::Disconnect => Command::DISCONNECT,
            Self::Repair => Command::REPAIR,
            Self::FactoryReset => Command::FACTORY_RESET,
            Self::PowerOff => Command::POWER_OFF,
        }
    }

    /// Whether the headset answers this request.
    pub fn reply_expectation(&self) -> ReplyExpectation {
        self.command().reply_expectation()
    }

    /// Encoded payload, validating every range and length.
    pub fn payload(&self) -> Result<Vec<u8>, ProtocolError> {
        Ok(match self {
            Self::FirmwareVersion
            | Self::BatteryLevel
            | Self::ClassicMac
            | Self::DeviceName
            | Self::Capabilities
            | Self::AudioState
            | Self::PromptVolume
            | Self::SceneMode
            | Self::EqPreset
            | Self::CustomEq
            | Self::ResetCustomEq
            | Self::ShutdownTimer
            | Self::CancelShutdownTimer
            | Self::InputSource
            | Self::BindDongle
            | Self::Disconnect
            | Self::Repair
            | Self::FactoryReset
            | Self::PowerOff => Vec::new(),
            Self::Rename(name) => encode_name(name)?,
            Self::SetPromptVolume(volume) => vec![volume.level()],
            Self::SetSceneMode(mode) => vec![mode.byte()],
            Self::SetEqPreset(preset) => vec![preset.byte()],
            Self::SetCustomEqBand { band, gain } => {
                let record = CustomEqRecord {
                    band: *band,
                    frequency_hz: band.frequency_hz(),
                    gain: *gain,
                    q: EQ_DEFAULT_Q,
                };
                let [_, _, frequency_hi, frequency_lo, gain_byte, q] = record.to_bytes();
                vec![
                    band.index(),
                    EQ_SINGLE_BAND_FILTER_RESERVED,
                    frequency_hi,
                    frequency_lo,
                    gain_byte,
                    q,
                ]
            }
            Self::SetCustomEq(settings) => encode_custom_eq(settings)?,
            Self::SetCustomEqSuffix { preset_id, name } => {
                let mut payload = preset_id.to_vec();
                // The empty name is the recorded way to clear a suffix: only
                // the four ID bytes travel.
                if !name.is_empty() {
                    payload.extend_from_slice(&encode_name(name)?);
                }
                payload
            }
            Self::SetShutdownTimer(timer) => timer.as_minutes().to_be_bytes().to_vec(),
            Self::Gesture(gesture) => vec![gesture.byte()],
            Self::SetGesture(mapping) => mapping.to_bytes().to_vec(),
            Self::SetInputSource(source) => vec![INPUT_GROUP, source.byte()],
        })
    }

    /// Encode the complete request frame.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        encode_request(self.command(), &self.payload()?)
    }
}

fn encode_name(name: &str) -> Result<Vec<u8>, ProtocolError> {
    let bytes = name.as_bytes();
    if bytes.is_empty() {
        return Err(ProtocolError::Unsupported("empty device name"));
    }
    if bytes.len() > DEVICE_NAME_LIMIT {
        return Err(ProtocolError::NameTooLong {
            len: bytes.len(),
            max: DEVICE_NAME_LIMIT,
        });
    }
    Ok(bytes.to_vec())
}

fn encode_custom_eq(settings: &CustomEqSettings) -> Result<Vec<u8>, ProtocolError> {
    let mut payload = settings.record_bytes().to_vec();
    if let Some(id) = settings.preset_id {
        payload.extend_from_slice(&id);
        if let Some(name) = &settings.name {
            payload.extend_from_slice(name.as_bytes());
        }
    }
    if payload.len() > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge { len: payload.len() });
    }
    Ok(payload)
}

// ---------------------------------------------------------------------------
// Decoders
// ---------------------------------------------------------------------------

fn expect_command(frame: &Frame, command: Command) -> Result<(), ProtocolError> {
    if frame.command() != command {
        return Err(ProtocolError::WrongCommand {
            expected: command,
            actual: frame.command(),
        });
    }
    Ok(())
}

fn expect_payload(frame: &Frame, command: Command, len: usize) -> Result<&[u8], ProtocolError> {
    expect_command(frame, command)?;
    if frame.payload().len() != len {
        return Err(ProtocolError::UnexpectedPayloadLength {
            command,
            len: frame.payload().len(),
        });
    }
    Ok(frame.payload())
}

fn expect_payload_range(
    frame: &Frame,
    command: Command,
    min: usize,
    max: usize,
) -> Result<&[u8], ProtocolError> {
    expect_command(frame, command)?;
    let len = frame.payload().len();
    if len < min || len > max {
        return Err(ProtocolError::UnexpectedPayloadLength { command, len });
    }
    Ok(frame.payload())
}

/// `C6`: three version components.
pub fn decode_firmware_version(frame: &Frame) -> Result<FirmwareVersion, ProtocolError> {
    let payload = expect_payload(frame, Command::FIRMWARE_VERSION, 3)?;
    Ok(FirmwareVersion::new(payload[0], payload[1], payload[2]))
}

/// `D0`: battery percentage.
pub fn decode_battery_level(frame: &Frame) -> Result<BatteryLevel, ProtocolError> {
    let payload = expect_payload(frame, Command::BATTERY_LEVEL, 1)?;
    BatteryLevel::new(payload[0])
}

/// `C8`: six-byte Classic address in display order.
pub fn decode_classic_mac(frame: &Frame) -> Result<MacAddress, ProtocolError> {
    let payload = expect_payload(frame, Command::CLASSIC_MAC, 6)?;
    let mut octets = [0u8; 6];
    octets.copy_from_slice(payload);
    Ok(MacAddress::from_octets(octets))
}

/// `C9`: UTF-8 device name.
pub fn decode_device_name(frame: &Frame) -> Result<String, ProtocolError> {
    let payload = expect_payload_range(frame, Command::DEVICE_NAME, 1, DEVICE_NAME_LIMIT)?;
    String::from_utf8(payload.to_vec()).map_err(|_| ProtocolError::InvalidUtf8)
}

/// `D8`: capability vector.
pub fn decode_capabilities(frame: &Frame) -> Result<Capabilities, ProtocolError> {
    expect_command(frame, Command::CAPABILITIES)?;
    Capabilities::new(frame.payload().to_vec())
}

/// `C3`: internal audio/mode state code.
pub fn decode_audio_state(frame: &Frame) -> Result<AudioState, ProtocolError> {
    let payload = expect_payload(frame, Command::AUDIO_STATE, 1)?;
    Ok(AudioState(payload[0]))
}

/// `05`: prompt-volume level.
pub fn decode_prompt_volume(frame: &Frame) -> Result<PromptVolume, ProtocolError> {
    let payload = expect_payload(frame, Command::PROMPT_VOLUME, 1)?;
    Ok(PromptVolume::new(payload[0])?)
}

/// `08`: scene selection, optionally followed by the scene group byte.
pub fn decode_scene_mode(frame: &Frame) -> Result<SceneMode, ProtocolError> {
    let payload = expect_payload_range(frame, Command::SCENE_MODE, 1, 2)?;
    if let Some(group) = payload.get(1) {
        if *group != SCENE_GROUP {
            return Err(ProtocolError::InvalidValue {
                field: "scene group",
                value: *group,
            });
        }
    }
    SceneMode::try_from(payload[0])
}

/// `D5`: onboard EQ selection.
pub fn decode_eq_preset(frame: &Frame) -> Result<EqPreset, ProtocolError> {
    let payload = expect_payload(frame, Command::EQ_PRESET, 1)?;
    EqPreset::try_from(payload[0])
}

/// `43`: four-band EQ with the optional preset suffix.
pub fn decode_custom_eq(frame: &Frame) -> Result<CustomEqSettings, ProtocolError> {
    let payload = expect_payload_range(
        frame,
        Command::CUSTOM_EQ,
        2 + CUSTOM_EQ_RECORDS_LEN,
        MAX_PAYLOAD,
    )?;
    if payload[0] != CUSTOM_EQ_FORMAT {
        return Err(ProtocolError::InvalidValue {
            field: "custom eq format",
            value: payload[0],
        });
    }
    if usize::from(payload[1]) != CUSTOM_EQ_BANDS {
        return Err(ProtocolError::InvalidValue {
            field: "custom eq band count",
            value: payload[1],
        });
    }
    let body = &payload[2..];
    let records = parse_records(&body[..CUSTOM_EQ_RECORDS_LEN], Command::CUSTOM_EQ)?;
    let (preset_id, name) = parse_suffix(
        &body[CUSTOM_EQ_RECORDS_LEN..],
        Command::CUSTOM_EQ,
        payload.len(),
    )?;
    Ok(CustomEqSettings {
        format: payload[0],
        records,
        preset_id,
        name,
    })
}

/// `45`/`46`: four bare records without the format prefix.
pub fn decode_custom_eq_bulk(frame: &Frame) -> Result<CustomEqSettings, ProtocolError> {
    match frame.command() {
        Command::CUSTOM_EQ_RESET | Command::CUSTOM_EQ_BULK => {}
        other => {
            return Err(ProtocolError::WrongCommand {
                expected: Command::CUSTOM_EQ_BULK,
                actual: other,
            })
        }
    }
    let payload = frame.payload();
    if payload.len() < CUSTOM_EQ_RECORDS_LEN {
        return Err(ProtocolError::UnexpectedPayloadLength {
            command: frame.command(),
            len: payload.len(),
        });
    }
    let records = parse_records(&payload[..CUSTOM_EQ_RECORDS_LEN], frame.command())?;
    let (preset_id, name) = parse_suffix(
        &payload[CUSTOM_EQ_RECORDS_LEN..],
        frame.command(),
        payload.len(),
    )?;
    Ok(CustomEqSettings {
        format: CUSTOM_EQ_FORMAT,
        records,
        preset_id,
        name,
    })
}

fn parse_suffix(
    suffix: &[u8],
    command: Command,
    frame_len: usize,
) -> Result<(Option<[u8; 4]>, Option<String>), ProtocolError> {
    match suffix.len() {
        0 => Ok((None, None)),
        1..=3 => Err(ProtocolError::UnexpectedPayloadLength {
            command,
            len: frame_len,
        }),
        _ => {
            let mut id = [0u8; 4];
            id.copy_from_slice(&suffix[..4]);
            let name = if suffix.len() == 4 {
                None
            } else {
                Some(
                    String::from_utf8(suffix[4..].to_vec())
                        .map_err(|_| ProtocolError::InvalidUtf8)?,
                )
            };
            Ok((Some(id), name))
        }
    }
}

fn parse_records(
    bytes: &[u8],
    command: Command,
) -> Result<[CustomEqRecord; CUSTOM_EQ_BANDS], ProtocolError> {
    let mut records = [
        CustomEqRecord::baseline(CustomEqBand::Hz100),
        CustomEqRecord::baseline(CustomEqBand::Hz500),
        CustomEqRecord::baseline(CustomEqBand::Hz2000),
        CustomEqRecord::baseline(CustomEqBand::Hz8000),
    ];
    if bytes.len() < CUSTOM_EQ_RECORDS_LEN {
        return Err(ProtocolError::UnexpectedPayloadLength {
            command,
            len: bytes.len(),
        });
    }
    for (index, record) in records.iter_mut().enumerate() {
        let offset = index * CUSTOM_EQ_RECORD_LEN;
        *record = CustomEqRecord::parse(&bytes[offset..offset + CUSTOM_EQ_RECORD_LEN])?;
    }
    Ok(records)
}

/// `D3`: shutdown timer in minutes, big endian; zero is off.
pub fn decode_shutdown_timer(frame: &Frame) -> Result<ShutdownTimer, ProtocolError> {
    let payload = expect_payload(frame, Command::SHUTDOWN_TIMER, 2)?;
    Ok(ShutdownTimer::minutes(u16::from_be_bytes([
        payload[0], payload[1],
    ])))
}

/// `F0`/`F1`: gesture selector followed by the bound action.
pub fn decode_gesture_mapping(frame: &Frame) -> Result<GestureMapping, ProtocolError> {
    if !matches!(frame.command(), Command::GESTURE | Command::SET_GESTURE) {
        return Err(ProtocolError::WrongCommand {
            expected: Command::GESTURE,
            actual: frame.command(),
        });
    }
    let payload = expect_payload(frame, frame.command(), 2)?;
    Ok(GestureMapping::new(
        Gesture::try_from(payload[0])?,
        GestureAction::try_from(payload[1])?,
    ))
}

/// `61`: input group byte followed by the input selection.
///
/// The traced firmware fills this reply with the constant Bluetooth-facing
/// selector on both transports, so it is not global mode telemetry.
pub fn decode_input_source(frame: &Frame) -> Result<InputSource, ProtocolError> {
    let payload = expect_payload_range(frame, Command::INPUT_SOURCE, 1, 2)?;
    match payload {
        [selection] => InputSource::try_from(*selection),
        [group, selection] => {
            if *group != INPUT_GROUP {
                return Err(ProtocolError::InvalidValue {
                    field: "input group",
                    value: *group,
                });
            }
            InputSource::try_from(*selection)
        }
        _ => unreachable!("payload length is bounded to two bytes"),
    }
}

/// Setter acknowledgement.
pub fn decode_ack(frame: &Frame) -> Ack {
    Ack::new(frame.payload().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eq_gain_extremes_do_not_overflow() {
        assert!(EqGain::from_db(i16::MAX).is_err());
        assert!(EqGain::from_db(i16::MIN).is_err());
        assert!(EqGain::from_db(250).is_err());
        assert_eq!(EqGain::from_db(249).unwrap().encoded(), 255);
    }

    #[test]
    fn gesture_decoder_requires_a_gesture_command() {
        for command in [Command::GESTURE, Command::SET_GESTURE] {
            let frame = Frame::new(REPLY_HEADER, command, vec![0x05, 0x01]).unwrap();
            assert!(decode_gesture_mapping(&frame).is_ok());
        }
        let frame = Frame::new(REPLY_HEADER, Command::SHUTDOWN_TIMER, vec![0x05, 0x01]).unwrap();
        assert!(matches!(
            decode_gesture_mapping(&frame),
            Err(ProtocolError::WrongCommand { .. })
        ));
    }

    #[test]
    fn deque_parser_preserves_buffered_slice_after_front_removal() {
        let frame = Frame::new(REPLY_HEADER, Command::GESTURE, vec![0x05, 0x01]).unwrap();
        let bytes = frame.encode().unwrap();
        let mut parser = FrameStreamParser::new();
        for _ in 0..100 {
            parser.push(&[0x00, 0xFF]);
            parser.push(&bytes[..3]);
            assert_eq!(parser.buffered(), &bytes[..3]);
            parser.push(&bytes[3..]);
            assert_eq!(parser.next_frame().unwrap(), Some(frame.clone()));
            assert!(parser.buffered().is_empty());
        }
    }

    /// Live captures. Every reply, and the requests the specification lists,
    /// were recorded over RFCOMM or BLE; the remaining requests follow the same
    /// framing rule and appear in the local write trials.
    const CAPTURED: &[(&str, &str)] = &[
        ("version request", "aaec c6 0000 5c"),
        ("version reply", "bbec c6 0003 010104 76"),
        ("battery request", "aaec d0 0000 66"),
        ("battery reply", "bbec d0 0001 64 dc"),
        ("classic mac request", "aaec c8 0000 5e"),
        ("classic mac reply", "bbec c8 0006 c824788d23d7 60"),
        ("name request", "aaec c9 0000 5f"),
        (
            "name reply",
            "bbec c9 0012 484543415445204733e697a0e7babfe78988 3b",
        ),
        ("rename request", "aaec ca 000e 4845434154452047332074657374 92"),
        ("rename reply", "bbec ca 0001 01 73"),
        ("capabilities request", "aaec d8 0000 6e"),
        (
            "capabilities reply",
            "bbec d8 001a 0001010501010101000101012021030043700011000000000001 b0",
        ),
        ("audio state request", "aaec c3 0000 59"),
        ("audio state reply", "bbec c3 0001 03 6e"),
        ("audio state fallback reply", "bbec c3 0001 0d 78"),
        ("prompt request", "aaec 05 0000 9b"),
        ("prompt reply", "bbec 05 0001 07 b4"),
        ("prompt set request", "aaec 06 0001 06 a3"),
        ("prompt set reply", "bbec 06 0001 06 b4"),
        ("scene request", "aaec 08 0000 9e"),
        ("scene reply", "bbec 08 0002 0010 c1"),
        ("scene set request", "aaec 09 0001 01 a1"),
        ("scene set reply", "bbec 09 0001 01 b2"),
        ("eq preset request", "aaec d5 0000 6b"),
        ("eq preset reply", "bbec d5 0001 00 7d"),
        ("eq preset set request", "aaecc4 0001 02 5d"),
        ("eq preset set reply", "ccecc4 0001 02 7f"),
        ("custom eq request", "aaec 43 0000 d9"),
        (
            "custom eq reply",
            "bbec 43 001a 0604 000200640607 010201f40607 020207d00607 03021f400607 df",
        ),
        (
            "custom eq suffix reply",
            "bbec 43 0025 0604 000200640607 010201f40607 020207d00607 03021f400607 12345678 47332074657374 58",
        ),
        ("single band request", "aaec 44 0006 000000640507 50"),
        ("single band reply", "bbec 44 0001 01 ed"),
        ("custom reset request", "aaec 45 0000 db"),
        (
            "custom reset reply",
            "bbec 45 0018 000200640607 010201f40607 020207d00607 03021f400607 d5",
        ),
        (
            "custom bulk request",
            "aaec 46 0018 000200640607 010201f40607 020207d00607 03021f400607 c5",
        ),
        ("custom suffix request", "aaec 47 000b 1234567847332074657374 56"),
        ("custom suffix clear request", "aaec 47 0004 00000000 e1"),
        ("custom suffix reply", "bbec 47 0001 01 f0"),
        ("timer request", "aaec d3 0000 69"),
        ("timer reply", "bbec d3 0002 000a 86"),
        ("timer off reply", "bbec d3 0002 0000 7c"),
        ("timer set request", "aaec d1 0002 000a 73"),
        ("timer set reply", "ccecd1 0001 01 8b"),
        ("timer cancel request", "aaec d2 0000 68"),
        ("timer cancel reply", "ccecd2 0001 01 8c"),
        ("gesture request", "aaec f0 0001 05 8c"),
        ("gesture reply", "bbec f0 0002 0501 9f"),
        ("gesture set request", "aaec f1 0002 0501 8f"),
        ("gesture set reply", "bbec f1 0002 0501 a0"),
        ("input request", "aaec 61 0000 f7"),
        ("input reply", "bbec 61 0002 1401 1f"),
        ("input set request", "aaec 62 0002 1402 10"),
        ("input set reply", "bbec 62 0001 01 0b"),
        ("dongle bind request", "aaec bd 0000 53"),
        ("disconnect request", "aaec cd 0000 63"),
        ("repair request", "aaec cf 0000 65"),
        ("factory reset request", "aaec 07 0000 9d"),
        ("power off request", "aaec ce 0000 64"),
    ];

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<u8> = text
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        assert_eq!(digits.len() % 2, 0, "odd hex string {text:?}");
        digits
            .chunks(2)
            .map(|pair| {
                let text = std::str::from_utf8(pair).expect("ascii hex");
                u8::from_str_radix(text, 16).expect("hex digits")
            })
            .collect()
    }

    fn hex_of(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn captured(label: &str) -> Vec<u8> {
        let (_, frame) = CAPTURED
            .iter()
            .find(|(name, _)| *name == label)
            .unwrap_or_else(|| panic!("no capture named {label}"));
        hex(frame)
    }

    fn reply(bytes: &[u8]) -> Frame {
        let frames = parse_frames(bytes).expect("frames");
        assert_eq!(frames.len(), 1);
        frames.into_iter().next().expect("one frame")
    }

    #[test]
    fn every_capture_has_a_valid_checksum() {
        for (label, frame) in CAPTURED {
            let bytes = hex(frame);
            let (last, body) = bytes.split_last().expect("non-empty");
            assert_eq!(checksum(body), *last, "checksum of {label}");
        }
    }

    #[test]
    fn every_capture_parses_as_one_frame() {
        for (label, frame) in CAPTURED {
            let bytes = hex(frame);
            let frames = parse_frames(&bytes).unwrap_or_else(|error| panic!("{label}: {error}"));
            assert_eq!(frames.len(), 1, "{label}");
            assert_eq!(frames[0].encode().expect("re-encode"), bytes, "{label}");
        }
    }

    #[test]
    fn request_builders_match_captured_frames() {
        let baseline = CustomEqSettings::baseline();
        let cases: &[(Request, &str)] = &[
            (Request::FirmwareVersion, "version request"),
            (Request::BatteryLevel, "battery request"),
            (Request::ClassicMac, "classic mac request"),
            (Request::DeviceName, "name request"),
            (
                Request::Rename("HECATE G3 test".to_string()),
                "rename request",
            ),
            (Request::Capabilities, "capabilities request"),
            (Request::AudioState, "audio state request"),
            (Request::PromptVolume, "prompt request"),
            (
                Request::SetPromptVolume(PromptVolume::new(6).expect("level")),
                "prompt set request",
            ),
            (Request::SceneMode, "scene request"),
            (Request::SetSceneMode(SceneMode::Fps), "scene set request"),
            (Request::EqPreset, "eq preset request"),
            (
                Request::SetEqPreset(EqPreset::Rock),
                "eq preset set request",
            ),
            (Request::CustomEq, "custom eq request"),
            (
                Request::SetCustomEqBand {
                    band: CustomEqBand::Hz100,
                    gain: EqGain::from_db(-1).expect("gain"),
                },
                "single band request",
            ),
            (
                Request::SetCustomEq(Box::new(baseline)),
                "custom bulk request",
            ),
            (Request::ResetCustomEq, "custom reset request"),
            (
                Request::SetCustomEqSuffix {
                    preset_id: [0x12, 0x34, 0x56, 0x78],
                    name: "G3 test".to_string(),
                },
                "custom suffix request",
            ),
            (
                Request::SetCustomEqSuffix {
                    preset_id: [0, 0, 0, 0],
                    name: String::new(),
                },
                "custom suffix clear request",
            ),
            (Request::ShutdownTimer, "timer request"),
            (
                Request::SetShutdownTimer(ShutdownTimer::minutes(10)),
                "timer set request",
            ),
            (Request::CancelShutdownTimer, "timer cancel request"),
            (Request::Gesture(Gesture::DoublePress), "gesture request"),
            (
                Request::SetGesture(GestureMapping::new(
                    Gesture::DoublePress,
                    GestureAction::PlayPause,
                )),
                "gesture set request",
            ),
            (Request::InputSource, "input request"),
            (
                Request::SetInputSource(InputSource::Radio2G4),
                "input set request",
            ),
            (Request::BindDongle, "dongle bind request"),
            (Request::Disconnect, "disconnect request"),
            (Request::Repair, "repair request"),
            (Request::FactoryReset, "factory reset request"),
            (Request::PowerOff, "power off request"),
        ];
        for (request, label) in cases {
            let encoded = request
                .encode()
                .unwrap_or_else(|error| panic!("{label}: {error}"));
            assert_eq!(hex_of(&encoded), hex_of(&captured(label)), "{label}");
        }
    }

    #[test]
    fn reply_expectations_follow_the_captured_silence() {
        assert_eq!(
            Request::FirmwareVersion.reply_expectation(),
            ReplyExpectation::Required
        );
        assert_eq!(
            Request::SetPromptVolume(PromptVolume::MIN).reply_expectation(),
            ReplyExpectation::Optional
        );
        for request in [
            Request::BindDongle,
            Request::Disconnect,
            Request::Repair,
            Request::FactoryReset,
            Request::PowerOff,
        ] {
            assert_eq!(request.reply_expectation(), ReplyExpectation::None);
        }
    }

    #[test]
    fn decodes_version_battery_and_address() {
        assert_eq!(
            decode_firmware_version(&reply(&captured("version reply"))).unwrap(),
            FirmwareVersion::new(1, 1, 4)
        );
        assert_eq!(
            decode_battery_level(&reply(&captured("battery reply")))
                .unwrap()
                .percent(),
            100
        );
        assert_eq!(
            decode_classic_mac(&reply(&captured("classic mac reply")))
                .unwrap()
                .to_string(),
            "C8:24:78:8D:23:D7"
        );
    }

    #[test]
    fn decodes_device_names() {
        assert_eq!(
            decode_device_name(&reply(&captured("name reply"))).unwrap(),
            "HECATE G3无线版"
        );
        assert_eq!(
            decode_device_name(&reply(&hex("bbec c9 000e 4845434154452047332074657374 a2")))
                .unwrap(),
            "HECATE G3 test"
        );
    }

    #[test]
    fn decodes_capability_flags() {
        let capabilities = decode_capabilities(&reply(&captured("capabilities reply"))).unwrap();
        assert_eq!(capabilities.raw().len(), 26);
        assert!(capabilities.battery_display());
        assert!(capabilities.name_query());
        assert_eq!(capabilities.name_variant(), 5);
        assert!(capabilities.address_query());
        assert!(capabilities.firmware_query());
        assert!(capabilities.disconnect_ui());
        assert!(capabilities.repair_ui());
        assert!(!capabilities.no_input_auto_off());
        assert_eq!(capabilities.timed_shutdown_group(), TIMED_SHUTDOWN_GROUP);
        assert!(capabilities.power_off());
        assert!(capabilities.manual_ui());
        assert_eq!(capabilities.tap_reset_bits(), 0x20);
        assert_eq!(capabilities.eq_group(), EQ_GROUP);
        assert_eq!(capabilities.skin(), 0x03);
        assert_eq!(capabilities.control_layout(), 0x43);
        assert_eq!(capabilities.prompt_scene_bits(), 0x70);
        assert_eq!(capabilities.pair_codec_bits(), 0x00);
        assert_eq!(capabilities.input_source_bits(), 0x11);
        assert_eq!(capabilities.dongle_ui(), 0x01);
        assert_eq!(capabilities.byte(26), None);
    }

    #[test]
    fn decodes_audio_state_codes() {
        let mapped = decode_audio_state(&reply(&captured("audio state reply"))).unwrap();
        assert_eq!(mapped.code(), 0x03);
        assert!(mapped.is_known());
        let fallback = decode_audio_state(&reply(&captured("audio state fallback reply"))).unwrap();
        assert_eq!(fallback.code(), 0x0D);
        assert!(fallback.is_known());
        assert!(!AudioState(0x7F).is_known());
    }

    #[test]
    fn decodes_prompt_volume_and_rejects_out_of_range() {
        assert_eq!(
            decode_prompt_volume(&reply(&captured("prompt reply")))
                .unwrap()
                .level(),
            7
        );
        assert_eq!(
            decode_prompt_volume(&reply(&hex("bbec 05 0001 0f bc")))
                .unwrap()
                .level(),
            MAX_PROMPT_VOLUME
        );
        assert_eq!(
            decode_prompt_volume(&reply(&hex("bbec 05 0001 10 bd"))),
            Err(ProtocolError::InvalidValue {
                field: "prompt volume",
                value: 16
            })
        );
    }

    #[test]
    fn decodes_scene_mode_with_group() {
        assert_eq!(
            decode_scene_mode(&reply(&captured("scene reply"))).unwrap(),
            SceneMode::Balanced
        );
        assert_eq!(
            decode_scene_mode(&reply(&hex("bbec 08 0002 0110 c2"))).unwrap(),
            SceneMode::Fps
        );
        assert_eq!(
            decode_scene_mode(&reply(&hex("bbec 08 0002 0111 c3"))),
            Err(ProtocolError::InvalidValue {
                field: "scene group",
                value: 0x11
            })
        );
    }

    #[test]
    fn decodes_onboard_eq_presets() {
        for (byte, checksum_byte, preset) in [
            (0x00u8, 0x7Du8, EqPreset::Pop),
            (0x01, 0x7E, EqPreset::Classical),
            (0x02, 0x7F, EqPreset::Rock),
            (0x03, 0x80, EqPreset::Custom),
        ] {
            let frame = reply(&hex(&format!("bbecd50001{byte:02x}{checksum_byte:02x}")));
            assert_eq!(decode_eq_preset(&frame).unwrap(), preset);
        }
        assert_eq!(
            decode_eq_preset(&reply(&hex("bbec d5 0001 04 81"))),
            Err(ProtocolError::InvalidValue {
                field: "eq preset",
                value: 4
            })
        );
    }

    #[test]
    fn decodes_custom_eq_baseline_and_suffix() {
        let baseline = decode_custom_eq(&reply(&captured("custom eq reply"))).unwrap();
        assert_eq!(baseline, CustomEqSettings::baseline());
        assert_eq!(baseline.preset_id, None);

        let suffixed = decode_custom_eq(&reply(&captured("custom eq suffix reply"))).unwrap();
        assert_eq!(suffixed.records, CustomEqSettings::baseline().records);
        assert_eq!(suffixed.preset_id, Some([0x12, 0x34, 0x56, 0x78]));
        assert_eq!(suffixed.name.as_deref(), Some("G3 test"));

        let reset = decode_custom_eq_bulk(&reply(&captured("custom reset reply"))).unwrap();
        assert_eq!(reset, CustomEqSettings::baseline());
    }

    #[test]
    fn decodes_shutdown_timer() {
        assert_eq!(
            decode_shutdown_timer(&reply(&captured("timer reply")))
                .unwrap()
                .as_minutes(),
            10
        );
        let off = decode_shutdown_timer(&reply(&captured("timer off reply"))).unwrap();
        assert!(off.is_off());
        assert!(!ShutdownTimer::minutes(5).is_advertised());
        assert_eq!(ShutdownTimer::options().count(), 6);
    }

    #[test]
    fn decodes_gesture_mappings() {
        let mapping = decode_gesture_mapping(&reply(&captured("gesture reply"))).unwrap();
        assert_eq!(mapping.gesture, Gesture::DoublePress);
        assert_eq!(mapping.action, GestureAction::PlayPause);
        assert_eq!(
            decode_gesture_mapping(&reply(&hex("bbec f0 0002 0a03 a6"))).unwrap(),
            GestureMapping::new(Gesture::SinglePress, GestureAction::BatteryReport)
        );
        assert_eq!(
            decode_gesture_mapping(&reply(&hex("bbec f0 0002 4301 dd"))),
            Err(ProtocolError::InvalidValue {
                field: "gesture",
                value: 0x43
            })
        );
    }

    #[test]
    fn decodes_input_source() {
        assert_eq!(
            decode_input_source(&reply(&captured("input reply"))).unwrap(),
            InputSource::Bluetooth
        );
        assert_eq!(
            decode_input_source(&reply(&hex("bbec 61 0002 1402 20"))).unwrap(),
            InputSource::Radio2G4
        );
    }

    #[test]
    fn decodes_acknowledgements() {
        let marker = decode_ack(&reply(&captured("custom suffix reply")));
        assert!(marker.is_success_marker());
        assert!(!marker.echoes(&[0x00]));

        let echo = decode_ack(&reply(&captured("eq preset set reply")));
        assert!(echo.echoes(&[0x02]));
        assert!(!echo.is_success_marker());
    }

    #[test]
    fn stream_parser_accepts_byte_at_a_time_and_pipelined_frames() {
        let version = captured("version reply");
        let battery = captured("battery reply");
        let mut parser = FrameStreamParser::new();
        let mut frames = Vec::new();
        for byte in version.iter().chain(battery.iter()) {
            parser.push(&[*byte]);
            while let Some(frame) = parser.next_frame().expect("frame") {
                frames.push(frame);
            }
        }
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].command(), Command::FIRMWARE_VERSION);
        assert_eq!(frames[1].command(), Command::BATTERY_LEVEL);
        assert_eq!(parser.buffered(), &[] as &[u8]);
        assert_eq!(parser.discarded_bytes(), 0);
    }

    #[test]
    fn stream_parser_resynchronises_after_noise() {
        let mut parser = FrameStreamParser::new();
        parser.push(&hex("00ff7f"));
        parser.push(&captured("version reply"));
        assert_eq!(parser.discarded_bytes(), 3);
        let frame = parser.next_frame().expect("frame").expect("complete");
        assert_eq!(frame.command(), Command::FIRMWARE_VERSION);
        assert!(parser.next_frame().expect("end").is_none());
    }

    #[test]
    fn stream_parser_reports_a_bad_checksum_and_recovers() {
        let mut parser = FrameStreamParser::new();
        parser.push(&hex("aaec c6 0000 5d"));
        assert_eq!(
            parser.next_frame(),
            Err(ProtocolError::ChecksumMismatch {
                declared: 0x5D,
                computed: 0x5C
            })
        );
        assert_eq!(parser.discarded_bytes(), 1);
        parser.push(&captured("version request"));
        let frame = parser.next_frame().expect("frame").expect("complete");
        assert_eq!(frame.command(), Command::FIRMWARE_VERSION);
    }

    #[test]
    fn stream_parser_bounds_the_buffer_and_length() {
        let mut parser = FrameStreamParser::new();
        parser.push(&vec![0x5A; MAX_FRAME * 4]);
        assert!(parser.buffered().len() <= MAX_FRAME);
        assert!(parser.next_frame().expect("no frame").is_none());

        let mut oversize = FrameStreamParser::new();
        oversize.push(&hex("aaec 00 01ff 00"));
        assert_eq!(
            oversize.next_frame(),
            Err(ProtocolError::PayloadTooLarge { len: 0x01FF })
        );
    }

    #[test]
    fn stream_parser_keeps_pipelined_frames_beyond_one_frame_length() {
        let reply = captured("prompt reply");
        let bytes: Vec<u8> = (0..25).flat_map(|_| reply.clone()).collect();
        assert!(bytes.len() > MAX_FRAME * 2);
        let mut parser = FrameStreamParser::new();
        parser.push(&bytes);
        let mut count = 0;
        while parser.next_frame().expect("frame").is_some() {
            count += 1;
        }
        assert_eq!(count, 25);
    }

    #[test]
    fn frame_decode_rejects_malformed_input() {
        assert_eq!(
            Frame::decode(&hex("aaec c6 0000")),
            Err(ProtocolError::FrameTooShort { len: 5 })
        );
        assert_eq!(
            Frame::decode(&hex("7fec c6 0000 00")),
            Err(ProtocolError::UnknownHeader(0x7F))
        );
        assert_eq!(
            Frame::decode(&hex("aae7 c6 0000 00")),
            Err(ProtocolError::UnexpectedApplicationCode(0xE7))
        );
        assert_eq!(
            Frame::decode(&hex("aaec c6 0002 00 00")),
            Err(ProtocolError::LengthMismatch {
                declared: 8,
                actual: 7
            })
        );
        assert_eq!(
            Frame::decode(&hex("aaec c6 0000 00")),
            Err(ProtocolError::ChecksumMismatch {
                declared: 0x00,
                computed: 0x5C
            })
        );
    }

    #[test]
    fn requests_validate_ranges_and_lengths() {
        assert!(PromptVolume::new(16).is_err());
        assert!(PromptVolume::new(15).is_ok());
        assert!(SceneMode::try_from(2).is_err());
        assert!(EqPreset::try_from(4).is_err());
        assert!(CustomEqBand::try_from(4).is_err());
        assert!(Gesture::try_from(0x43).is_err());
        assert!(GestureAction::try_from(0x04).is_err());
        assert!(InputSource::try_from(0x03).is_err());
        assert!(BatteryLevel::new(101).is_err());
        assert!(EqGain::from_db(-7).is_err());
        assert_eq!(EqGain::from_db(-6).expect("floor").encoded(), 0x00);
        assert_eq!(EqGain::from_encoded(0x05).db(), -1);
        assert_eq!(
            EqGain::from_db(0).expect("neutral").encoded(),
            EQ_GAIN_NEUTRAL_ENCODED
        );

        let too_long = Request::Rename("x".repeat(DEVICE_NAME_LIMIT + 1));
        assert_eq!(
            too_long.payload(),
            Err(ProtocolError::NameTooLong {
                len: DEVICE_NAME_LIMIT + 1,
                max: DEVICE_NAME_LIMIT
            })
        );
        assert_eq!(
            Request::Rename(String::new()).payload(),
            Err(ProtocolError::Unsupported("empty device name"))
        );
        assert!(Request::Rename("x".repeat(DEVICE_NAME_LIMIT))
            .payload()
            .is_ok());
        assert_eq!(
            Request::SetCustomEqSuffix {
                preset_id: [0; 4],
                name: "y".repeat(DEVICE_NAME_LIMIT + 1)
            }
            .payload(),
            Err(ProtocolError::NameTooLong {
                len: DEVICE_NAME_LIMIT + 1,
                max: DEVICE_NAME_LIMIT
            })
        );
    }

    #[test]
    fn frames_answer_their_requests() {
        let request = Request::PromptVolume;
        let frame = reply(&captured("prompt reply"));
        assert!(frame.answers(&request));
        assert!(!frame.answers(&Request::SceneMode));
        assert!(frame.is_reply());
        assert!(!frame.is_request());
    }

    #[test]
    fn mac_addresses_parse_and_render_in_display_order() {
        for text in ["C8:24:78:8D:23:D7", "c8-24-78-8d-23-d7", "C824788D23D7"] {
            assert_eq!(
                MacAddress::parse(text).unwrap().to_string(),
                "C8:24:78:8D:23:D7"
            );
        }
        assert!(matches!(
            MacAddress::parse("C8:24:78").map_err(ProtocolError::from),
            Err(ProtocolError::InvalidAddress(_))
        ));
        assert!(matches!(
            MacAddress::parse("C8:24:78:8D:23:ZZ").map_err(ProtocolError::from),
            Err(ProtocolError::InvalidAddress(_))
        ));
    }

    #[test]
    fn custom_eq_settings_round_trip_records() {
        let settings = CustomEqSettings::baseline()
            .with_band_gain(CustomEqBand::Hz8000, EqGain::from_db(-3).expect("gain"));
        let bytes = settings.record_bytes();
        assert_eq!(bytes[18], 0x03);
        assert_eq!(bytes[19], EQ_FILTER_TYPE_READBACK);
        assert_eq!(&bytes[20..22], &0x1F40u16.to_be_bytes());
        assert_eq!(bytes[22], 0x03);
        assert_eq!(bytes[23], EQ_DEFAULT_Q);

        let payload = Request::SetCustomEq(Box::new(settings.clone()))
            .payload()
            .expect("payload");
        assert_eq!(payload.len(), CUSTOM_EQ_RECORDS_LEN);

        let with_suffix = CustomEqSettings {
            preset_id: Some([0; 4]),
            name: Some("ignored".to_string()),
            ..settings.clone()
        };
        assert!(settings.bands_equal(&with_suffix));
        assert!(!settings.bands_equal(
            &settings.with_band_gain(CustomEqBand::Hz8000, EqGain::from_db(1).expect("gain"))
        ));
    }
}
