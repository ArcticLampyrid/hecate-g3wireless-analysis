//! Native OS-visible SCSI transport. Discovery sends only standard INQUIRY.
//! Linux requires access to /dev/sg* (or /dev/sd*); discovery opens the node
//! read-only, programming read-write. Windows SCSI pass-through needs a
//! read-write handle and therefore elevation, even for INQUIRY.
//! Without node access, discovery falls back to the identity the OS cached
//! from its own INQUIRY (Linux sysfs, Windows storage descriptor); programming
//! always needs the device node itself.
use crate::{
    codec::inquiry_cdb,
    invalid,
    loaders::{lookup, Family},
    JieliError, Result,
};
use std::{
    collections::VecDeque,
    fs::File,
    path::{Path, PathBuf},
};

/// The data transfer of one SCSI command: none, host-to-device, or
/// device-to-host with a maximum length. A bidirectional transfer cannot be
/// expressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataPhase<'a> {
    None,
    Out(&'a [u8]),
    In(usize),
}
impl DataPhase<'_> {
    fn len(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Out(data) => data.len(),
            Self::In(n) => *n,
        }
    }
}
pub trait ScsiTransport {
    /// Send a 6..16-byte CDB. An `In` phase returns the bytes actually
    /// transferred (at most the requested length); `None`/`Out` return no data,
    /// and a short `Out` transfer is an error.
    fn exchange(&mut self, cdb: &[u8], data: DataPhase<'_>) -> Result<Vec<u8>>;
    /// Whether `error` from the final `FC 0C` reset means the device dropped
    /// off the bus while resetting (an expected outcome once flash is verified).
    fn is_reset_disconnect(&self, _error: &JieliError) -> bool {
        false
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inquiry {
    pub vendor: String,
    pub product: String,
    pub revision: String,
}
impl Inquiry {
    pub fn is_uboot(&self) -> bool {
        self.product.eq_ignore_ascii_case("UBOOT1.00")
    }
    pub fn family_name(&self) -> Result<String> {
        self.vendor
            .get(..4)
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| invalid("short SCSI vendor identity"))
    }
    /// The embedded loader family of a UBOOT1.00 target, from its vendor field.
    pub fn uboot_family(&self) -> Option<&'static Family> {
        self.is_uboot()
            .then(|| self.family_name().ok())
            .flatten()
            .and_then(|name| lookup(&name).ok())
    }
}
fn trimmed(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\0')
        .trim()
        .to_owned()
}
pub fn read_inquiry(transport: &mut dyn ScsiTransport) -> Result<Inquiry> {
    let data = transport.exchange(&inquiry_cdb(), DataPhase::In(36))?;
    if data.len() < 36 {
        return Err(invalid("short standard INQUIRY"));
    }
    Ok(Inquiry {
        vendor: trimmed(&data[8..16]),
        product: trimmed(&data[16..32]),
        revision: trimmed(&data[32..36]),
    })
}
/// Where a listed INQUIRY identity came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InquirySource {
    /// A standard INQUIRY sent to the device node.
    Device,
    /// The OS's INQUIRY strings from its own device scan (Linux sysfs, Windows
    /// storage descriptor), used when the device node is not accessible.
    KernelCache,
}
/// One storage inventory row. `device` is present once the input resolved;
/// `input` is kept only when resolution itself failed.
#[derive(Clone, Debug, Default)]
pub struct StorageListing {
    pub input: Option<String>,
    pub device: Option<PathBuf>,
    pub inquiry: Option<(Inquiry, InquirySource)>,
    pub usb_vid: Option<u16>,
    pub usb_pid: Option<u16>,
    pub error: Option<String>,
}
/// A USB storage target presenting a supported UBOOT1.00 family.
#[derive(Clone, Debug)]
pub struct ScsiDevice {
    pub path: PathBuf,
    pub vendor: String,
    pub product: String,
    pub revision: String,
    pub usb_vid: Option<u16>,
    pub usb_pid: Option<u16>,
}
/// Retries of a read-write open refused with `EACCES` on Linux, and their
/// spacing: about 1.5 s for udev to apply the session ACL to a new node.
const OPEN_ACL_RETRIES: usize = 10;
const OPEN_ACL_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(150);
pub struct NativeScsiTransport {
    file: File,
    path: PathBuf,
}
impl NativeScsiTransport {
    /// Open a device node read-write for programming.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(path.as_ref(), true)
    }
    fn open_with(path: &Path, write: bool) -> Result<Self> {
        let path = normalize_path(path)?;
        let open = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(write)
                .open(&path)
        };
        let mut result = open();
        // A node found right after a UBOOT handoff can exist before
        // systemd-udevd has applied its `uaccess` ACL; wait out that window
        // instead of reporting a permission error.
        if cfg!(target_os = "linux") && write {
            for _ in 0..OPEN_ACL_RETRIES {
                match &result {
                    Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                        std::thread::sleep(OPEN_ACL_RETRY_DELAY);
                        result = open();
                    }
                    _ => break,
                }
            }
        }
        Ok(Self {
            file: result?,
            path,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}
/// Common argument checks of the native transports.
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
fn validate_exchange(cdb: &[u8], data: DataPhase<'_>) -> Result<()> {
    if !(6..=16).contains(&cdb.len()) {
        return Err(invalid(format!("unsupported CDB length {}", cdb.len())));
    }
    if data.len() > u32::MAX as usize {
        return Err(invalid("SCSI transfer length overflow"));
    }
    Ok(())
}
/// The reply of a completed command given the bytes actually transferred.
#[cfg_attr(not(any(target_os = "linux", target_os = "windows")), allow(dead_code))]
fn completed(data: DataPhase<'_>, mut buffer: Vec<u8>, transferred: usize) -> Result<Vec<u8>> {
    if transferred > data.len() {
        return Err(invalid(format!(
            "invalid SCSI transfer: {transferred} of {}",
            data.len()
        )));
    }
    match data {
        DataPhase::In(_) => {
            buffer.truncate(transferred);
            Ok(buffer)
        }
        DataPhase::Out(out) if transferred != out.len() => Err(invalid(format!(
            "short SCSI output transfer: {transferred} of {}",
            out.len()
        ))),
        DataPhase::Out(_) | DataPhase::None => Ok(Vec::new()),
    }
}
#[cfg(target_os = "linux")]
fn normalize_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(invalid("SCSI device path must be absolute"));
    }
    Ok(path.to_owned())
}
#[cfg(target_os = "windows")]
fn normalize_path(path: &Path) -> Result<PathBuf> {
    let s = path
        .to_str()
        .ok_or_else(|| invalid("non-Unicode Windows storage path"))?;
    if s.contains('\0') {
        return Err(invalid("NUL in storage path"));
    }
    let s = s.trim_end_matches(['\\', '/']);
    if s.starts_with(r"\\.\") || s.starts_with(r"\\?\") {
        return Ok(PathBuf::from(s));
    }
    if s.to_ascii_lowercase().starts_with("physicaldrive")
        || (s.len() == 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.ends_with(':'))
    {
        return Ok(PathBuf::from(format!(r"\\.\{s}")));
    }
    Err(invalid(
        "expected PhysicalDriveN, drive letter, or Windows device path",
    ))
}
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn normalize_path(_path: &Path) -> Result<PathBuf> {
    Err(invalid("UBOOT SCSI is supported on Linux and Windows"))
}

#[cfg(target_os = "linux")]
mod native {
    use super::*;
    use std::{
        ffi::{c_int, c_uint, c_ulong, c_ushort, c_void},
        os::fd::AsRawFd,
    };
    /// Linux UAPI `<scsi/sg.h>` constants.
    mod sg {
        use super::*;
        pub const SG_IO: c_ulong = 0x2285;
        pub const SG_INTERFACE_ID_ORIG: c_int = b'S' as c_int;
        pub const SG_DXFER_NONE: c_int = -1;
        pub const SG_DXFER_TO_DEV: c_int = -2;
        pub const SG_DXFER_FROM_DEV: c_int = -3;
        pub const SG_INFO_OK_MASK: c_uint = 0x1;
        pub const SG_INFO_CHECK: c_uint = 0x1;
    }
    /// Linux `<scsi/scsi_status.h>` host-byte codes that mean the target or
    /// its transport went away, as a USB device does when it resets.
    mod host {
        pub const DID_NO_CONNECT: u16 = 0x01;
        pub const DID_TIME_OUT: u16 = 0x03;
        pub const DID_BAD_TARGET: u16 = 0x04;
        pub const DID_ABORT: u16 = 0x05;
        pub const DID_ERROR: u16 = 0x07;
        pub const DID_RESET: u16 = 0x08;
        pub const DID_TRANSPORT_DISRUPTED: u16 = 0x0e;
        pub const DID_TRANSPORT_FAILFAST: u16 = 0x0f;
        pub const DISCONNECTED: [u16; 8] = [
            DID_NO_CONNECT,
            DID_TIME_OUT,
            DID_BAD_TARGET,
            DID_ABORT,
            DID_ERROR,
            DID_RESET,
            DID_TRANSPORT_DISRUPTED,
            DID_TRANSPORT_FAILFAST,
        ];
    }
    /// Linux UAPI `<scsi/sg.h>` `sg_io_hdr_t`; repr(C) preserves pointer-size alignment.
    #[repr(C)]
    struct SgIoHdr {
        interface_id: c_int,
        dxfer_direction: c_int,
        cmd_len: u8,
        mx_sb_len: u8,
        iovec_count: c_ushort,
        dxfer_len: c_uint,
        dxferp: *mut c_void,
        cmdp: *const u8,
        sbp: *mut u8,
        timeout: c_uint,
        flags: c_uint,
        pack_id: c_int,
        usr_ptr: *mut c_void,
        status: u8,
        masked_status: u8,
        msg_status: u8,
        sb_len_wr: u8,
        host_status: c_ushort,
        driver_status: c_ushort,
        resid: c_int,
        duration: c_uint,
        info: c_uint,
    }
    impl ScsiTransport for NativeScsiTransport {
        fn exchange(&mut self, cdb: &[u8], data: DataPhase<'_>) -> Result<Vec<u8>> {
            validate_exchange(cdb, data)?;
            let mut buffer = match data {
                DataPhase::In(n) => vec![0; n],
                DataPhase::None | DataPhase::Out(_) => Vec::new(),
            };
            let (direction, dxferp): (c_int, *mut c_void) = match data {
                DataPhase::None => (sg::SG_DXFER_NONE, std::ptr::null_mut()),
                // The kernel only reads a to-device buffer.
                DataPhase::Out(out) => (sg::SG_DXFER_TO_DEV, out.as_ptr().cast_mut().cast()),
                DataPhase::In(_) => (sg::SG_DXFER_FROM_DEV, buffer.as_mut_ptr().cast()),
            };
            let mut sense = [0u8; 64];
            let mut io = SgIoHdr {
                interface_id: sg::SG_INTERFACE_ID_ORIG,
                dxfer_direction: direction,
                cmd_len: cdb.len() as u8,
                mx_sb_len: sense.len() as u8,
                iovec_count: 0,
                dxfer_len: data.len() as c_uint,
                dxferp,
                cmdp: cdb.as_ptr(),
                sbp: sense.as_mut_ptr(),
                timeout: 60_000,
                flags: 0,
                pack_id: 0,
                usr_ptr: std::ptr::null_mut(),
                status: 0,
                masked_status: 0,
                msg_status: 0,
                sb_len_wr: 0,
                host_status: 0,
                driver_status: 0,
                resid: 0,
                duration: 0,
                info: 0,
            };
            // SAFETY: SG_IO is synchronous. `io` is a correctly laid out
            // sg_io_hdr_t whose CDB, sense and data pointers refer to buffers
            // that outlive the call, with lengths matching their allocations;
            // the kernel writes only to `sense`, `io` and an in-phase `buffer`.
            let status = unsafe { libc::ioctl(self.file.as_raw_fd(), sg::SG_IO, &mut io) };
            if status < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            if io.status != 0
                || io.host_status != 0
                || io.driver_status != 0
                || io.info & sg::SG_INFO_OK_MASK == sg::SG_INFO_CHECK
            {
                return Err(JieliError::Scsi {
                    status: io.status,
                    sense: sense[..(io.sb_len_wr as usize).min(sense.len())].to_vec(),
                    host_status: io.host_status,
                    driver_status: io.driver_status,
                    detail: format!(
                        "host={:04x} driver={:04x} info={:08x}",
                        io.host_status, io.driver_status, io.info
                    ),
                });
            }
            let resid = usize::try_from(io.resid)
                .ok()
                .filter(|r| *r <= data.len())
                .ok_or_else(|| invalid("invalid SG_IO residual"))?;
            completed(data, buffer, data.len() - resid)
        }
        fn is_reset_disconnect(&self, error: &JieliError) -> bool {
            match error {
                JieliError::Io(e) => matches!(
                    e.raw_os_error(),
                    Some(libc::ENODEV | libc::ENXIO | libc::EIO)
                ),
                JieliError::Scsi { host_status, .. } => host::DISCONNECTED.contains(host_status),
                _ => false,
            }
        }
    }
    /// USB idVendor/idProduct of the nearest USB device above a sysfs node.
    fn usb_identity(device: &Path) -> Option<(u16, u16)> {
        let device = std::fs::canonicalize(device).ok()?;
        device.ancestors().find_map(|parent| {
            let read = |file: &str| {
                std::fs::read_to_string(parent.join(file))
                    .ok()
                    .and_then(|s| u16::from_str_radix(s.trim(), 16).ok())
            };
            Some((read("idVendor")?, read("idProduct")?))
        })
    }
    /// The sysfs SCSI device directory behind /dev/sgN or /dev/sdX.
    fn sysfs_device(path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?;
        ["scsi_generic", "block"]
            .iter()
            .map(|class| {
                Path::new("/sys/class")
                    .join(class)
                    .join(name)
                    .join("device")
            })
            .find(|device| device.exists())
    }
    pub fn usb_ids(path: &Path) -> Option<(u16, u16)> {
        usb_identity(&sysfs_device(path)?)
    }
    pub fn cached_inquiry(path: &Path) -> Option<Inquiry> {
        let device = sysfs_device(path)?;
        let read = |file: &str| {
            std::fs::read(device.join(file))
                .ok()
                .map(|bytes| trimmed(&bytes))
        };
        Some(Inquiry {
            vendor: read("vendor")?,
            product: read("model")?,
            revision: read("rev")?,
        })
    }
    /// SG_IO INQUIRY is permitted on a read-only Linux node.
    pub const INQUIRY_NEEDS_WRITE: bool = false;
    /// Every USB-backed SCSI disk, one node per SCSI device.
    pub fn paths() -> Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        let mut identities = std::collections::HashSet::new();
        // Prefer generic SCSI nodes to avoid block-device alias duplication.
        for class in ["scsi_generic", "block"] {
            let Ok(entries) = std::fs::read_dir(Path::new("/sys/class").join(class)) else {
                continue;
            };
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let whole_disk = name.starts_with("sd") && !entry.path().join("partition").exists();
                if class == "block" && !whole_disk {
                    continue;
                }
                let device = entry.path().join("device");
                if usb_identity(&device).is_none() {
                    continue;
                }
                if identities.insert(std::fs::canonicalize(&device)?) {
                    paths.push(Path::new("/dev").join(name));
                }
            }
        }
        paths.sort();
        Ok(paths)
    }
}

#[cfg(target_os = "windows")]
mod native {
    use super::*;
    use std::{ffi::c_void, mem::size_of, os::windows::io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::{
            ERROR_DEVICE_NOT_CONNECTED, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_SUCH_DEVICE,
            ERROR_SEM_TIMEOUT, HANDLE,
        },
        Storage::{
            FileSystem::{
                BusTypeUsb, QueryDosDeviceW, FILE_DEVICE_DISK, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
            },
            IscsiDisc::{
                IOCTL_SCSI_PASS_THROUGH_DIRECT, SCSI_IOCTL_DATA_IN, SCSI_IOCTL_DATA_OUT,
                SCSI_IOCTL_DATA_UNSPECIFIED, SCSI_PASS_THROUGH_DIRECT,
            },
        },
        System::{
            Ioctl::{
                PropertyStandardQuery, StorageDeviceProperty, IOCTL_STORAGE_GET_DEVICE_NUMBER,
                IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER,
                STORAGE_PROPERTY_QUERY, VOLUME_DISK_EXTENTS,
            },
            IO::DeviceIoControl,
        },
    };
    /// Pass-through request with its sense buffer in the same allocation.
    #[repr(C)]
    struct Packet {
        pass: SCSI_PASS_THROUGH_DIRECT,
        sense: [u8; 32],
    }
    /// Marker for the plain-integer windows-sys structures this module reads
    /// from IOCTL output; every bit pattern is a valid value of each.
    trait Pod: Copy {}
    impl Pod for VOLUME_DISK_EXTENTS {}
    impl Pod for STORAGE_DEVICE_NUMBER {}
    impl Pod for STORAGE_DEVICE_DESCRIPTOR {}
    fn read_pod<T: Pod>(bytes: &[u8]) -> Option<T> {
        // SAFETY: the length is checked, read_unaligned has no alignment
        // requirement, and `Pod` types accept any bit pattern.
        (bytes.len() >= size_of::<T>())
            .then(|| unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<T>()) })
    }
    /// A buffered DeviceIoControl; returns the output byte count.
    fn ioctl(file: &File, code: u32, input: &[u8], output: &mut [u8]) -> Result<usize> {
        let mut returned = 0;
        // SAFETY: the handle is open for the lifetime of `file`; input and
        // output pointers and lengths describe live slices, and the call is
        // synchronous (no OVERLAPPED).
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as HANDLE,
                code,
                input.as_ptr().cast(),
                input.len() as u32,
                output.as_mut_ptr().cast(),
                output.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if returned as usize > output.len() {
            return Err(invalid("invalid Windows IOCTL output length"));
        }
        Ok(returned as usize)
    }
    impl ScsiTransport for NativeScsiTransport {
        fn exchange(&mut self, cdb: &[u8], data: DataPhase<'_>) -> Result<Vec<u8>> {
            validate_exchange(cdb, data)?;
            let mut buffer = match data {
                DataPhase::In(n) => vec![0; n],
                DataPhase::None | DataPhase::Out(_) => Vec::new(),
            };
            let (direction, pointer): (u32, *mut c_void) = match data {
                DataPhase::None => (SCSI_IOCTL_DATA_UNSPECIFIED, std::ptr::null_mut()),
                // The driver only reads a data-out buffer.
                DataPhase::Out(out) => (SCSI_IOCTL_DATA_OUT, out.as_ptr().cast_mut().cast()),
                DataPhase::In(_) => (SCSI_IOCTL_DATA_IN, buffer.as_mut_ptr().cast()),
            };
            let mut command = [0u8; 16];
            command[..cdb.len()].copy_from_slice(cdb);
            let mut packet = Packet {
                pass: SCSI_PASS_THROUGH_DIRECT {
                    Length: size_of::<SCSI_PASS_THROUGH_DIRECT>() as u16,
                    ScsiStatus: 0,
                    PathId: 0,
                    TargetId: 0,
                    Lun: 0,
                    CdbLength: cdb.len() as u8,
                    SenseInfoLength: 32,
                    DataIn: direction as u8,
                    DataTransferLength: data.len() as u32,
                    TimeOutValue: 60,
                    DataBuffer: pointer,
                    SenseInfoOffset: std::mem::offset_of!(Packet, sense) as u32,
                    Cdb: command,
                },
                sense: [0; 32],
            };
            let mut returned = 0;
            let packet_ptr = (&mut packet as *mut Packet).cast::<c_void>();
            let size = size_of::<Packet>() as u32;
            // SAFETY: `packet` is a SCSI_PASS_THROUGH_DIRECT followed by its
            // sense buffer at SenseInfoOffset, used as both input and output.
            // DataBuffer is null for no data or points to a live buffer of
            // DataTransferLength bytes; the call is synchronous.
            let ok = unsafe {
                DeviceIoControl(
                    self.file.as_raw_handle() as HANDLE,
                    IOCTL_SCSI_PASS_THROUGH_DIRECT,
                    packet_ptr,
                    size,
                    packet_ptr,
                    size,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            if packet.pass.ScsiStatus != 0 {
                let sense_len = (packet.pass.SenseInfoLength as usize).min(packet.sense.len());
                return Err(JieliError::Scsi {
                    status: packet.pass.ScsiStatus,
                    sense: packet.sense[..sense_len].to_vec(),
                    host_status: 0,
                    driver_status: 0,
                    detail: "SCSI_PASS_THROUGH_DIRECT".into(),
                });
            }
            completed(data, buffer, packet.pass.DataTransferLength as usize)
        }
        fn is_reset_disconnect(&self, error: &JieliError) -> bool {
            matches!(error, JieliError::Io(e) if e.raw_os_error().is_some_and(|code| {
                [ERROR_SEM_TIMEOUT, ERROR_DEVICE_NOT_CONNECTED, ERROR_NO_SUCH_DEVICE]
                    .contains(&(code as u32))
            }))
        }
    }
    fn physical_drive(number: u32) -> PathBuf {
        PathBuf::from(format!(r"\\.\PhysicalDrive{number}"))
    }
    pub fn resolve(input: &Path) -> Result<PathBuf> {
        let path = normalize_path(input)?;
        let file = std::fs::OpenOptions::new().read(true).open(&path)?;
        let s = path.to_string_lossy();
        let volume = s.len() == 6 && s.ends_with(':');
        if volume {
            let mut buf = [0u8; 256];
            let n = ioctl(&file, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut buf)?;
            let extents = read_pod::<VOLUME_DISK_EXTENTS>(&buf[..n])
                .filter(|e| e.NumberOfDiskExtents == 1)
                .ok_or_else(|| invalid("volume must resolve to exactly one physical disk"))?;
            return Ok(physical_drive(extents.Extents[0].DiskNumber));
        }
        let mut buf = [0u8; size_of::<STORAGE_DEVICE_NUMBER>()];
        let n = ioctl(&file, IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut buf)?;
        let number = read_pod::<STORAGE_DEVICE_NUMBER>(&buf[..n])
            .filter(|d| d.DeviceType == FILE_DEVICE_DISK)
            .ok_or_else(|| invalid("not a Windows disk device"))?;
        Ok(physical_drive(number.DeviceNumber))
    }
    /// The storage device descriptor and its trailing string area.
    fn descriptor(path: &Path) -> Option<(STORAGE_DEVICE_DESCRIPTOR, Vec<u8>)> {
        let file = std::fs::OpenOptions::new().read(true).open(path).ok()?;
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        // SAFETY: STORAGE_PROPERTY_QUERY is a plain repr(C) structure; the
        // slice covers exactly its bytes and does not outlive `query`.
        let input = unsafe {
            std::slice::from_raw_parts(
                (&query as *const STORAGE_PROPERTY_QUERY).cast::<u8>(),
                size_of::<STORAGE_PROPERTY_QUERY>(),
            )
        };
        let mut buf = vec![0u8; 1024];
        let n = ioctl(&file, IOCTL_STORAGE_QUERY_PROPERTY, input, &mut buf).ok()?;
        buf.truncate(n);
        Some((read_pod::<STORAGE_DEVICE_DESCRIPTOR>(&buf)?, buf))
    }
    /// A NUL-terminated descriptor string at `offset` (0 means absent).
    fn descriptor_string(buf: &[u8], offset: u32) -> String {
        let tail = buf
            .get(offset as usize..)
            .filter(|_| offset != 0)
            .unwrap_or(&[]);
        let end = tail.iter().position(|b| *b == 0).unwrap_or(tail.len());
        trimmed(&tail[..end])
    }
    pub fn usb_ids(_path: &Path) -> Option<(u16, u16)> {
        None
    }
    pub fn cached_inquiry(path: &Path) -> Option<Inquiry> {
        let (d, buf) = descriptor(path)?;
        Some(Inquiry {
            vendor: descriptor_string(&buf, d.VendorIdOffset),
            product: descriptor_string(&buf, d.ProductIdOffset),
            revision: descriptor_string(&buf, d.ProductRevisionOffset),
        })
    }
    /// IOCTL_SCSI_PASS_THROUGH_DIRECT requires read and write access.
    pub const INQUIRY_NEEDS_WRITE: bool = true;
    /// Every physical disk whose storage descriptor reports BusTypeUsb.
    pub fn paths() -> Result<Vec<PathBuf>> {
        let mut capacity = 4096;
        let buffer = loop {
            let mut buffer = vec![0u16; capacity];
            // SAFETY: a null device name lists all MS-DOS device names into
            // `buffer`, whose length in UTF-16 units is passed as the limit.
            let count =
                unsafe { QueryDosDeviceW(std::ptr::null(), buffer.as_mut_ptr(), capacity as u32) };
            if count != 0 {
                buffer.truncate(count as usize);
                break buffer;
            }
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER as i32) && capacity < 1 << 20 {
                capacity *= 2;
                continue;
            }
            return Err(e.into());
        };
        let mut result = Vec::new();
        for name in buffer.split(|c| *c == 0).filter(|s| !s.is_empty()) {
            let name = String::from_utf16_lossy(name);
            if !name.starts_with("PhysicalDrive") {
                continue;
            }
            let path = normalize_path(Path::new(&name))?;
            if descriptor(&path).is_some_and(|(d, _)| d.BusType == BusTypeUsb) {
                result.push(path);
            }
        }
        result.sort();
        Ok(result)
    }
}
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod native {
    use super::*;
    pub const INQUIRY_NEEDS_WRITE: bool = false;
    pub fn usb_ids(_path: &Path) -> Option<(u16, u16)> {
        None
    }
    pub fn cached_inquiry(_path: &Path) -> Option<Inquiry> {
        None
    }
    pub fn paths() -> Result<Vec<PathBuf>> {
        Err(invalid("SCSI unsupported on this OS"))
    }
}
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
impl ScsiTransport for NativeScsiTransport {
    fn exchange(&mut self, _: &[u8], _: DataPhase<'_>) -> Result<Vec<u8>> {
        Err(invalid("SCSI unsupported on this OS"))
    }
}
/// Resolve a drive letter through disk extents on Windows; physical disks never
/// require a mounted filesystem. Linux returns its canonical device path.
pub fn resolve_device_path(path: impl AsRef<Path>) -> Result<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        native::resolve(path.as_ref())
    }
    #[cfg(target_os = "linux")]
    {
        Ok(std::fs::canonicalize(normalize_path(path.as_ref())?)?)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = path;
        Err(invalid("unsupported OS"))
    }
}
/// Standard INQUIRY from the device node. A permission failure falls back to
/// the kernel-cached identity, which only passive discovery may use.
fn identify(path: &Path) -> Result<(Inquiry, InquirySource)> {
    let opened = NativeScsiTransport::open_with(path, native::INQUIRY_NEEDS_WRITE);
    match opened.and_then(|mut t| read_inquiry(&mut t)) {
        Ok(inquiry) => Ok((inquiry, InquirySource::Device)),
        Err(JieliError::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            native::cached_inquiry(path)
                .map(|inquiry| (inquiry, InquirySource::KernelCache))
                .ok_or(JieliError::Io(e))
        }
        Err(e) => Err(e),
    }
}
fn listing(path: PathBuf) -> StorageListing {
    let usb = native::usb_ids(&path);
    let (inquiry, error) = match identify(&path) {
        Ok(found) => (Some(found), None),
        Err(e) => (None, Some(e.to_string())),
    };
    StorageListing {
        input: None,
        device: Some(path),
        inquiry,
        usb_vid: usb.map(|ids| ids.0),
        usb_pid: usb.map(|ids| ids.1),
        error,
    }
}
/// Storage inventory with standard INQUIRY only: no loader upload or reset.
/// Without explicit paths, every USB-backed disk is listed.
pub fn list_storage_devices(explicit_paths: &[PathBuf]) -> Result<Vec<StorageListing>> {
    if explicit_paths.is_empty() {
        return Ok(native::paths()?.into_iter().map(listing).collect());
    }
    Ok(explicit_paths
        .iter()
        .map(|input| match resolve_device_path(input) {
            Ok(path) => listing(path),
            Err(e) => StorageListing {
                input: Some(input.display().to_string()),
                error: Some(e.to_string()),
                ..StorageListing::default()
            },
        })
        .collect())
}
/// USB storage targets whose INQUIRY presents UBOOT1.00 with a supported family.
pub fn enumerate_devices() -> Result<Vec<ScsiDevice>> {
    Ok(native::paths()?
        .into_iter()
        .filter_map(|path| {
            let (inquiry, _) = identify(&path).ok()?;
            inquiry.uboot_family()?;
            let usb = native::usb_ids(&path);
            Some(ScsiDevice {
                path,
                vendor: inquiry.vendor,
                product: inquiry.product,
                revision: inquiry.revision,
                usb_vid: usb.map(|ids| ids.0),
                usb_pid: usb.map(|ids| ids.1),
            })
        })
        .collect())
}

/// Scripted byte-exact transport for offline unit tests, not acceptance evidence.
/// `out` holds an output phase, `response_length` an input phase.
#[derive(Clone, Debug)]
pub struct MockExchange {
    pub cdb: Vec<u8>,
    pub out: Vec<u8>,
    pub response_length: usize,
    pub reply: Vec<u8>,
}
#[derive(Default, Debug)]
pub struct MockScsiTransport {
    pub expected: VecDeque<MockExchange>,
    pub calls: Vec<MockExchange>,
}
impl MockScsiTransport {
    pub fn new(exchanges: impl IntoIterator<Item = MockExchange>) -> Self {
        Self {
            expected: exchanges.into_iter().collect(),
            calls: Vec::new(),
        }
    }
    pub fn assert_finished(&self) {
        assert!(
            self.expected.is_empty(),
            "{} exchanges remain",
            self.expected.len()
        );
    }
}
impl ScsiTransport for MockScsiTransport {
    fn exchange(&mut self, cdb: &[u8], data: DataPhase<'_>) -> Result<Vec<u8>> {
        let e = self
            .expected
            .pop_front()
            .ok_or_else(|| invalid("unexpected mock SCSI transaction"))?;
        let (out, response_length) = match data {
            DataPhase::None => (Vec::new(), 0),
            DataPhase::Out(out) => (out.to_vec(), 0),
            DataPhase::In(n) => (Vec::new(), n),
        };
        let call = MockExchange {
            cdb: cdb.to_vec(),
            out,
            response_length,
            reply: Vec::new(),
        };
        let matches =
            e.cdb == call.cdb && e.out == call.out && e.response_length == call.response_length;
        self.calls.push(call);
        if !matches {
            return Err(invalid("mock SCSI transaction mismatch"));
        }
        Ok(e.reply)
    }
}
/// OS CSPRNG for host nonces and plain-CDB tails.
pub(crate) fn random_bytes(bytes: &mut [u8]) -> Result<()> {
    getrandom::fill(bytes)
        .map_err(|e| std::io::Error::other(format!("OS random source: {e}")).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inquiry_uses_six_byte_cdb() {
        let mut reply = vec![b' '; 36];
        reply[8..12].copy_from_slice(b"BR28");
        reply[16..25].copy_from_slice(b"UBOOT1.00");
        reply[32..36].copy_from_slice(b"1.00");
        let mut mock = MockScsiTransport::new([MockExchange {
            cdb: vec![0x12, 0, 0, 0, 36, 0],
            out: Vec::new(),
            response_length: 36,
            reply,
        }]);
        let inquiry = read_inquiry(&mut mock).unwrap();
        mock.assert_finished();
        assert_eq!(inquiry.uboot_family().unwrap().name, "br28");
        assert_eq!(inquiry.revision, "1.00");
    }
    #[test]
    fn completion_checks() {
        assert!(validate_exchange(&[0; 5], DataPhase::None).is_err());
        assert!(validate_exchange(&[0; 17], DataPhase::None).is_err());
        assert!(validate_exchange(&[0; 6], DataPhase::In(36)).is_ok());
        assert_eq!(
            completed(DataPhase::In(36), vec![1; 36], 20).unwrap().len(),
            20
        );
        assert!(completed(DataPhase::In(4), vec![1; 4], 5).is_err());
        assert!(completed(DataPhase::Out(&[0; 16]), Vec::new(), 8).is_err());
        assert!(completed(DataPhase::Out(&[0; 16]), Vec::new(), 16)
            .unwrap()
            .is_empty());
        assert!(completed(DataPhase::None, Vec::new(), 0)
            .unwrap()
            .is_empty());
    }
}
