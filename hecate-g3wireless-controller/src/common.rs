//! Value types shared by the HID and Bluetooth codecs.
//!
//! Both control paths carry the same headset identity (MAC address, three-byte
//! firmware version), the same prompt-volume range and the same auto-off
//! table. Each type is defined once here and re-exported by [`crate::hid`] and
//! [`crate::bluetooth`]; each codec converts [`RangeError`] and
//! [`AddressError`] into its own `ProtocolError`.

use std::fmt;

use thiserror::Error;

/// A byte field outside its documented range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("{field} value {value} is out of range")]
pub struct RangeError {
    pub field: &'static str,
    pub value: u8,
}

/// Text that is not a six-octet address.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid Bluetooth address {0:?}")]
pub struct AddressError(pub String);

// ---------------------------------------------------------------------------
// MAC address
// ---------------------------------------------------------------------------

/// Address in display order (most significant octet first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct MacAddress([u8; 6]);

/// Meaning of a six-byte MAC payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacState {
    /// All-zero record; the dongle has no linked headset.
    Unlinked,
    /// Broadcast address; never a valid identity.
    Broadcast,
    /// A concrete address.
    Assigned,
}

impl MacAddress {
    pub const fn new(octets: [u8; 6]) -> Self {
        Self(octets)
    }

    /// Alias of [`MacAddress::new`] used by the Bluetooth codec.
    pub const fn from_octets(octets: [u8; 6]) -> Self {
        Self(octets)
    }

    pub const fn bytes(self) -> [u8; 6] {
        self.0
    }

    /// Display-order octets.
    pub const fn octets(self) -> [u8; 6] {
        self.0
    }

    /// Parse `C8:24:78:8D:23:D7`, `c8-24-78-8d-23-d7` or `C824788D23D7`.
    pub fn parse(text: &str) -> Result<Self, AddressError> {
        let invalid = || AddressError(text.to_owned());
        let digits = text
            .chars()
            .filter(|c| *c != ':' && *c != '-')
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect::<Option<Vec<u8>>>()
            .filter(|digits| digits.len() == 12)
            .ok_or_else(invalid)?;
        Ok(Self(std::array::from_fn(|i| {
            (digits[i * 2] << 4) | digits[i * 2 + 1]
        })))
    }

    pub fn state(self) -> MacState {
        match self.0 {
            [0, 0, 0, 0, 0, 0] => MacState::Unlinked,
            [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF] => MacState::Broadcast,
            _ => MacState::Assigned,
        }
    }

    pub fn is_unlinked(self) -> bool {
        self.state() == MacState::Unlinked
    }

    pub fn is_assigned(self) -> bool {
        self.state() == MacState::Assigned
    }
}

impl fmt::Display for MacAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{g:02X}")
    }
}

impl std::str::FromStr for MacAddress {
    type Err = AddressError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

// ---------------------------------------------------------------------------
// Firmware version
// ---------------------------------------------------------------------------

/// Three-component firmware version, for example `1.1.4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct FirmwareVersion {
    pub major: u8,
    pub minor: u8,
    pub patch: u8,
}

impl FirmwareVersion {
    pub const fn new(major: u8, minor: u8, patch: u8) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    pub const fn from_bytes(bytes: [u8; 3]) -> Self {
        Self::new(bytes[0], bytes[1], bytes[2])
    }

    pub const fn as_bytes(self) -> [u8; 3] {
        [self.major, self.minor, self.patch]
    }
}

impl fmt::Display for FirmwareVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

// ---------------------------------------------------------------------------
// Prompt volume
// ---------------------------------------------------------------------------

/// Prompt-volume level `0..=15`: HID main-channel command `07` and Bluetooth
/// commands `05` / `06` share the range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PromptVolume(u8);

impl PromptVolume {
    pub const MAX_LEVEL: u8 = 15;
    pub const MIN: Self = Self(0);
    pub const MAX: Self = Self(Self::MAX_LEVEL);

    pub const fn new(level: u8) -> Result<Self, RangeError> {
        if level <= Self::MAX_LEVEL {
            Ok(Self(level))
        } else {
            Err(RangeError {
                field: "prompt volume",
                value: level,
            })
        }
    }

    /// Nearest valid level for an unchecked UI value.
    pub fn saturating(level: i32) -> Self {
        Self(level.clamp(0, i32::from(Self::MAX_LEVEL)) as u8)
    }

    pub const fn level(self) -> u8 {
        self.0
    }

    /// Wire byte; identical to [`PromptVolume::level`].
    pub const fn value(self) -> u8 {
        self.0
    }
}

impl fmt::Display for PromptVolume {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl TryFrom<u8> for PromptVolume {
    type Error = RangeError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

// ---------------------------------------------------------------------------
// Auto-off timer table
// ---------------------------------------------------------------------------

/// Auto-off minutes offered by both HID command `04` and the Bluetooth timed
/// shutdown group (`0` disables the timer).
pub const OFF_TIMER_MINUTES: [u8; 6] = [0, 10, 20, 30, 60, 90];

/// [`OFF_TIMER_MINUTES`] widened to the Bluetooth 16-bit minute field.
pub const fn off_timer_minutes_u16() -> [u16; OFF_TIMER_MINUTES.len()] {
    let mut out = [0u16; OFF_TIMER_MINUTES.len()];
    let mut index = 0;
    while index < out.len() {
        out[index] = OFF_TIMER_MINUTES[index] as u16;
        index += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Telemetry fields
// ---------------------------------------------------------------------------

/// A headset or dongle field read by a refresh, on either channel. A
/// refresh that misses some fields records them instead of failing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryField {
    /// HID combined info (`00`): link, battery and firmware.
    DeviceStatus,
    MacAddress,
    DongleFirmware,
    FirmwareVersion,
    BatteryLevel,
    DeviceName,
    PromptVolume,
    SoundMode,
    EqPreset,
    CustomEq,
    AutoOff,
}

impl fmt::Display for TelemetryField {
    /// Technical name for diagnostics.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DeviceStatus => "info",
            Self::MacAddress => "mac",
            Self::DongleFirmware => "dongle_version",
            Self::FirmwareVersion => "firmware_version",
            Self::BatteryLevel => "battery",
            Self::DeviceName => "device_name",
            Self::PromptVolume => "prompt_volume",
            Self::SoundMode => "scene_mode",
            Self::EqPreset => "eq_preset",
            Self::CustomEq => "custom_eq",
            Self::AutoOff => "shutdown_timer",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_parses_every_spelling_and_classifies_state() {
        for text in ["C8:24:78:8D:23:D7", "c8-24-78-8d-23-d7", "C824788D23D7"] {
            assert_eq!(
                MacAddress::parse(text).unwrap().to_string(),
                "C8:24:78:8D:23:D7"
            );
        }
        assert!(MacAddress::parse("C8:24:78").is_err());
        assert!(MacAddress::parse("C8:24:78:8D:23:ZZ").is_err());
        assert!(MacAddress::default().is_unlinked());
        assert_eq!(MacAddress::new([0xFF; 6]).state(), MacState::Broadcast);
        assert!(MacAddress::new([1, 2, 3, 4, 5, 6]).is_assigned());
    }

    #[test]
    fn prompt_volume_range_is_shared() {
        assert_eq!(PromptVolume::new(15).map(PromptVolume::level), Ok(15));
        assert_eq!(
            PromptVolume::new(16),
            Err(RangeError {
                field: "prompt volume",
                value: 16
            })
        );
        assert_eq!(PromptVolume::saturating(-3), PromptVolume::MIN);
        assert_eq!(PromptVolume::saturating(99), PromptVolume::MAX);
    }
}
