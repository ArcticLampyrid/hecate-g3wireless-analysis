//! HECATE G3 Wireless cross-platform controller.
//!
//! - [`hid`], [`bluetooth`], [`jieli`] and [`linux_quirk`] are the hardware
//!   backends.
//! - [`common`] holds the value types both codecs share.
//! - [`state`] holds the immutable application state and its projection into
//!   the Slint window; [`message`] holds the typed status events and errors
//!   the state records.
//! - [`i18n`] renders typed values as text in the selected language; it is
//!   the only place that produces user-facing strings.
//! - [`controller`] wires the window callbacks to the backends.

pub mod bluetooth;
pub mod common;
pub mod controller;
pub mod i18n;
pub mod message;
pub use jieli_flasher as jieli;
pub mod hid;
pub mod linux_quirk;
pub mod state;

slint::include_modules!();
