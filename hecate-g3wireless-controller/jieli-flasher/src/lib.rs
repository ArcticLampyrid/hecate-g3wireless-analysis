//! Standalone Jieli new-UFW and UBOOT1.00 implementation for the 17 recovered
//! loader families (BR21..WL83).
//!
//! - [`ufw`] parses and prepares UFW packages offline.
//! - [`loaders`] is the embedded RAM loader catalog; no caller-supplied loaders.
//! - [`plan`] is the one-session programmer ([`plan::flash_package`]).
//! - [`scsi`] is the OS-visible storage transport and standard-INQUIRY discovery.
//!
//! CRCs establish integrity, not firmware authenticity. No operation is retried.
//! Product or model policy (which package belongs to which device) is the
//! caller's concern; this crate selects the family only from the live target.
pub mod codec;
pub mod loaders;
pub mod plan;
pub mod scsi;
pub mod ufw;

use plan::FlashReport;

/// Every failure of the crate. Protocol and package checks that callers may
/// want to branch on have structured variants; the rest are [`Self::Invalid`].
#[derive(Debug, thiserror::Error)]
pub enum JieliError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The command completed with a SCSI, host-adapter or driver error.
    /// `host_status`/`driver_status` are Linux `SG_IO` values (0 elsewhere).
    #[error("SCSI status {status:02x}, sense {sense:02x?}: {detail}")]
    Scsi {
        status: u8,
        sense: Vec<u8>,
        host_status: u16,
        driver_status: u16,
        detail: String,
    },
    /// The package CPU tag does not belong to the live loader family.
    #[error("package CPU discriminator {package_chip} incompatible with device family {family}; no RAM upload performed")]
    FamilyMismatch {
        family: &'static str,
        package_chip: u8,
    },
    /// The loader-reported product ID differs from the caller's constraint.
    #[error("product {field} mismatch: got {actual:04X}, expected {expected:04X}")]
    ProductMismatch {
        field: &'static str,
        actual: u16,
        expected: u16,
    },
    /// The uploaded RAM loader read back differently; it was not executed.
    #[error("RAM readback mismatch at {address:#x}; not executing")]
    ReadbackMismatch { address: u32 },
    /// An `FC 13` region CRC differs from the planned content.
    #[error(
        "FC13 region CRC mismatch at {address:#x}: actual {actual:04x}, expected {expected:04x}"
    )]
    CrcMismatch {
        address: u32,
        actual: u16,
        expected: u16,
    },
    /// A package exceeds the parser's entry-count or decoded-size limits.
    #[error("UFW resource limit: {0}")]
    ResourceLimit(String),
    /// An image cannot be laid out or planned within the supported geometry.
    #[error("image layout: {0}")]
    Layout(String),
    /// A failure after the session report was created. `report` records how
    /// far the session got, in particular whether the image was already
    /// programmed and CRC-verified before the failing step.
    #[error("{error}{}", if report.flash_verified { " (image already programmed and CRC-verified)" } else { "" })]
    FlashFailure {
        error: Box<JieliError>,
        report: Box<FlashReport>,
    },
}
impl JieliError {
    /// The session report preserved by a failed [`plan::flash_package`].
    pub fn partial_report(&self) -> Option<&FlashReport> {
        match self {
            Self::FlashFailure { report, .. } => Some(report),
            _ => None,
        }
    }
    /// The underlying failure, without the [`Self::FlashFailure`] wrapper.
    pub fn cause(&self) -> &JieliError {
        match self {
            Self::FlashFailure { error, .. } => error.cause(),
            other => other,
        }
    }
}
pub(crate) fn invalid(message: impl Into<String>) -> JieliError {
    JieliError::Invalid(message.into())
}
pub(crate) fn layout(message: impl Into<String>) -> JieliError {
    JieliError::Layout(message.into())
}
pub(crate) fn resource_limit(message: impl Into<String>) -> JieliError {
    JieliError::ResourceLimit(message.into())
}
pub(crate) type Result<T> = std::result::Result<T, JieliError>;
pub(crate) fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}
pub(crate) fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
pub(crate) fn span(data: &[u8], start: u32, size: u32) -> Result<&[u8]> {
    let end = u64::from(start) + u64::from(size);
    if end > data.len() as u64 {
        return Err(invalid("data span outside buffer"));
    }
    Ok(&data[start as usize..end as usize])
}

/// Unit-test sample packages: two official BR28 UFW files. They are read from
/// `JIELI_FLASHER_TEST_UFW_DIR`, or by default from the parent workspace's
/// `resources/firmware/`; the library itself embeds no firmware package.
/// Without the variable and the default directory, package tests are skipped;
/// an explicitly configured but unreadable package still fails the test.
#[cfg(test)]
pub(crate) mod fixtures {
    use std::path::{Path, PathBuf};
    pub fn ufw(name: &str) -> Option<Vec<u8>> {
        let (dir, explicit) = match std::env::var_os("JIELI_FLASHER_TEST_UFW_DIR") {
            Some(dir) => (PathBuf::from(dir), true),
            None => (
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/firmware"),
                false,
            ),
        };
        if !explicit && !dir.is_dir() {
            eprintln!(
                "skipping: {} absent; set JIELI_FLASHER_TEST_UFW_DIR",
                dir.display()
            );
            return None;
        }
        let path = dir.join(name);
        Some(
            std::fs::read(&path)
                .unwrap_or_else(|e| panic!("test package {} unavailable ({e})", path.display())),
        )
    }
}
