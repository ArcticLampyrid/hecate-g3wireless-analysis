//! EDIFIER v2 Bluetooth control channel for the HECATE G3 Wireless headset.
//!
//! - [protocol] is a pure codec: framing, the command set, typed requests,
//!   strict decoders and the bounded stream parser.
//! - [transport] discovers peers, opens RFCOMM (Linux and Windows) or the
//!   experimental BLE GATT link, serialises exchanges and pairs every setter
//!   with an independent readback.
//!
//! Bluetooth is a control path of its own. It shares no command numbering with
//! the HECATE HID transport: Bluetooth 0x06 is prompt volume, not the HID main
//! effect gate, and the Bluetooth mode selector 0x62 is not the HID wired/USB
//! value. Keep the namespaces apart.
//!
//! Blocking model: one [transport::Client] owns its link and must be driven
//! from one thread. The UI polls it from a worker.
//!
//! ```ignore
//! use hecate_g3wireless_controller::bluetooth::{
//!     open_default, Client, EqPreset, InputSource, PromptVolume, SceneMode,
//! };
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let (peer, link) = open_default(std::time::Duration::from_secs(5))?;
//! println!("{}", peer.address);
//! let mut client = Client::new(link);
//! println!("firmware {}", client.firmware_version()?);
//! println!("battery {}", client.battery_level()?);
//! if client.capabilities()?.battery_display() {
//!     println!("battery display advertised");
//! }
//! let volume = client.set_prompt_volume(PromptVolume::new(5)?)?;
//! assert!(volume.confirmed());
//! client.set_scene_mode(SceneMode::Fps)?;
//! client.set_eq_preset(EqPreset::Rock)?;
//! // A deferred toggle, not an idempotent assignment:
//! client.set_input_source(InputSource::Radio2G4)?;
//! # Ok(())
//! # }
//! ```

pub mod protocol;
pub mod transport;

pub use protocol::*;
pub use transport::*;
