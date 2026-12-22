//! HECATE G3 Wireless HID stack.
//!
//! - [`protocol`] is a pure codec: constants, channel selection, 64-byte frame
//!   encoding/decoding, channel-typed requests ([`MainRequest`] for `E0`/`D0`,
//!   [`LightingRequest`] for `ED`, [`LocalRequest`] for `02`), strict decoders
//!   and descriptor parsing.
//! - [`transport`] discovers the vendor collections through `hidapi`, verifies
//!   their report descriptors, serialises bounded exchanges and exposes the
//!   telemetry and control surface.
//!
//! Blocking model: one [`HidTransport`] owns its open paths and must be driven
//! from one thread. The UI polls or calls it from a worker.
//!
//! ```ignore
//! use hecate_g3wireless_controller::hid::{
//!     DeviceRole, DeviceSelection, HidTransport, OnboardSoundGate, PromptVolume,
//! };
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut hid = HidTransport::open(DeviceSelection::default())?;
//! let dongle = hid.refresh_dongle_telemetry()?;
//! println!("dongle {:?}, link {:?}", dongle.firmware, dongle.link);
//! if hid.is_attached(DeviceRole::Headset) {
//!     let headset = hid.refresh_headset_telemetry()?;
//!     println!("headset {:?}", headset.battery_percent());
//! }
//! hid.set_onboard_sound_gate(DeviceRole::Headset, OnboardSoundGate::Off)?;
//! hid.set_prompt_volume(DeviceRole::Headset, PromptVolume::new(5)?)?;
//! # Ok(())
//! # }
//! ```

pub mod protocol;
pub mod transport;

pub use protocol::*;
pub use transport::*;
