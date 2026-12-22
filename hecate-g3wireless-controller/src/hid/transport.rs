//! Cross-platform HID discovery and bounded request/response transport.
//!
//! Discovery enumerates every attached `35BB:A21F` headset and `35BB:A220`
//! dongle as a separate [`DiscoveredHidDevice`]. A path is usable only when
//! its HID report descriptor exposes the vendor usage pair `06 01 FF 09 01`
//! and a 63-byte IN/OUT report; on Linux the descriptor is read from sysfs when
//! the hidapi build cannot return it. Missing descriptors are reported instead
//! of silently selecting an audio or consumer-control collection.
//!
//! I/O follows the wireless exchange rules: one request per device, stale input
//! drained first, every wait bounded, and replies accepted only when report ID,
//! magic, command and payload shape match. A zero acknowledgement proves
//! delivery, never that a setting took effect.
//!
//! Blocking API: run [`HidTransport`] on a worker thread. It serialises access
//! to each open path, so no competing reader inside this process can interleave
//! reports.

use std::collections::BTreeSet;
use std::ffi::{CStr, CString};
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hidapi::{DeviceInfo, HidApi, HidDevice, HidError};

pub use crate::common::TelemetryField;

use super::protocol::{
    self, channel_for_report_id, decode, decode_ack, decode_combined_info, decode_lighting_state,
    decode_mac, decode_dongle_record, decode_dongle_version, Ack, AutoOffTimer, Channel,
    CombinedInfo, ConnectionMode, DeviceRole, Frame, LightingRequest, LightingState, LightingWrite,
    LocalRequest, MacAddress, MainRequest, OnboardSoundGate, PromptVolume, ProtocolError,
    DongleDeviceRecord, DongleFirmwareVersion, ReportSize, Request, ResetScope, SoundControl,
    SoundMode, REPORT_SIZE, VENDOR_ID, VENDOR_USAGE, VENDOR_USAGE_PAGE,
};

/// Main-channel reply budget.
pub const DEFAULT_TIMEOUT_MS: u64 = 1_500;
/// Dongle-local replies can take longer while the dongle services USB.
pub const LOCAL_TIMEOUT_MS: u64 = 5_000;
/// Size of the input reports the vendor collection declares.
const READ_SLICE_MS: i32 = 100;
/// Hidraw's sysfs descriptor class.
#[cfg(target_os = "linux")]
const HIDRAW_CLASS: &str = "/sys/class/hidraw";
/// Legacy usage page some host stacks report for the vendor collection.
const LEGACY_VENDOR_USAGE_PAGE: u16 = 0xFF02;

/// Transport-level failure. Protocol failures keep their own variant so the UI
/// can distinguish a malformed reply from a missing device.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("HID I/O error: {0}")]
    Hid(#[from] HidError),
    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("no {0} HID device is attached")]
    NotAttached(DeviceRole),
    #[error("more than one {0} is attached; select a USB serial")]
    Ambiguous(DeviceRole),
    #[error("no usable {role} vendor collection: {detail}")]
    NoUsablePath { role: DeviceRole, detail: String },
    #[error("the {0} report is not exposed by the opened descriptor")]
    ChannelNotExposed(Channel),
    #[error("HID report descriptor is unavailable; refusing to guess report sizes")]
    DescriptorUnavailable,
    #[error("{channel}: no reply to command {command:02X} within {timeout_ms} ms")]
    Timeout {
        channel: Channel,
        command: u8,
        timeout_ms: u64,
    },
    #[error("{0}: input did not become quiet")]
    InputNeverQuiet(Channel),
    #[error("short HID write: {written}/{expected} bytes")]
    ShortWrite { written: usize, expected: usize },
    #[error("device returned {0} bytes for a {max}-byte report", max = REPORT_SIZE)]
    OversizedRead(usize),
    #[error("{channel}: command {command:02X} returned nonzero acknowledgement {status:02X}")]
    DeviceRejected {
        channel: Channel,
        command: u8,
        status: u8,
    },
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

impl TransportError {
    /// Actionable hint for UI error banners.
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::NoUsablePath { .. }
            | Self::DescriptorUnavailable
            | Self::ChannelNotExposed(_) => Some(
                "The vendor HID collection is missing. On Linux apply \
                 usbcore.quirks=35bb:a220:r,35bb:a21f:r and power-cycle the USB port; \
                 close other HID tools first and check the udev rule.",
            ),
            Self::InputNeverQuiet(_) => {
                Some("Another process keeps reading or writing this HID device.")
            }
            Self::Timeout { .. } => Some(
                "No matching reply. The device may be unlinked, old firmware may drop \
                      wireless replies, or another manager may own the interface.",
            ),
            _ => None,
        }
    }
}

/// One physical vendor collection that discovery could inspect.
#[derive(Debug, Clone)]
pub struct DiscoveredHidDevice {
    pub role: DeviceRole,
    pub product_id: u16,
    pub path: CString,
    pub serial: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub interface_number: i32,
    pub usage_page: u16,
    pub usage: u16,
    /// Descriptor length when it could be read.
    pub descriptor_len: Option<usize>,
    /// Descriptor contains `06 01 FF 09 01`.
    pub has_vendor_usage: bool,
    /// Parsed report sizes.
    pub report_sizes: Vec<ReportSize>,
    /// Descriptor exposes the vendor 63-byte IN/OUT report.
    pub descriptor_verified: bool,
    /// First open/descriptor error, retained for diagnostics.
    pub open_error: Option<String>,
}

impl DiscoveredHidDevice {
    pub fn path_display(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    /// Does the verified descriptor expose the channel's 63-byte report?
    pub fn exposes(&self, channel: Channel) -> bool {
        self.report_sizes
            .iter()
            .any(|size| size.report_id == channel.report_id() && size.has_vendor_io())
    }

    /// Channels this path can serve according to the descriptor.
    pub fn channels(&self) -> Vec<Channel> {
        let mut channels = Vec::new();
        for size in &self.report_sizes {
            if !size.has_vendor_io() {
                continue;
            }
            if let Some(channel) = channel_for_report_id(self.role, size.report_id) {
                if !channels.contains(&channel) {
                    channels.push(channel);
                }
            }
        }
        channels
    }
}

/// Optional serial pinning. An empty selection accepts exactly one physical
/// device per role and refuses ambiguity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceSelection {
    pub headset_serial: Option<String>,
    pub dongle_serial: Option<String>,
}

impl DeviceSelection {
    pub fn serial_for(&self, role: DeviceRole) -> Option<&str> {
        match role {
            DeviceRole::Headset => self.headset_serial.as_deref(),
            DeviceRole::Dongle => self.dongle_serial.as_deref(),
        }
    }

    pub fn with_headset_serial(mut self, serial: impl Into<String>) -> Self {
        self.headset_serial = Some(serial.into());
        self
    }

    pub fn with_dongle_serial(mut self, serial: impl Into<String>) -> Self {
        self.dongle_serial = Some(serial.into());
        self
    }
}

/// Report direction in a [`TraceEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Out,
    In,
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Out => f.write_str("tx"),
            Self::In => f.write_str("rx"),
        }
    }
}

/// Raw report observed on the wire, including padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceEvent {
    pub direction: Direction,
    pub channel: Channel,
    pub report: [u8; REPORT_SIZE],
    pub note: Option<String>,
}

impl TraceEvent {
    pub fn hex(&self) -> String {
        self.report
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn command(&self) -> u8 {
        self.report[4]
    }
}

/// Trace sink receiving raw reports. Keep it cheap: it runs inside I/O.
pub type TraceCallback = Box<dyn FnMut(&TraceEvent) + Send>;

struct OpenPath {
    path: CString,
    report_ids: Vec<u8>,
    descriptor_verified: bool,
    device: HidDevice,
}

struct OpenDevice {
    role: DeviceRole,
    serial: Option<String>,
    paths: Vec<OpenPath>,
}

/// Bounded, serialised access to the attached HECATE devices.
pub struct HidTransport {
    devices: Vec<OpenDevice>,
    trace: Option<TraceCallback>,
}

impl fmt::Debug for HidTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HidTransport")
            .field("roles", &self.attached())
            .field("paths", &self.path_count())
            .finish()
    }
}

/// Enumerate the HECATE headset and dongle, including descriptor inspection.
///
/// Both attached devices produce separate entries even when they enumerate
/// through the same parent hub. A single dongle can produce several entries
/// on operating systems that expose one path per HID collection.
pub fn discover_hid_devices() -> Result<Vec<DiscoveredHidDevice>, TransportError> {
    let api = HidApi::new()?;
    Ok(discover_with(&api))
}

fn discover_with(api: &HidApi) -> Vec<DiscoveredHidDevice> {
    let mut discovered = Vec::new();
    let mut seen_paths: BTreeSet<Vec<u8>> = BTreeSet::new();
    for info in api.device_list() {
        if info.vendor_id() != VENDOR_ID {
            continue;
        }
        let Some(role) = DeviceRole::from_product_id(info.product_id()) else {
            continue;
        };
        if !interface_candidate(info) {
            continue;
        }
        let path = info.path().to_owned();
        if !seen_paths.insert(path.as_bytes().to_vec()) {
            continue;
        }
        discovered.push(probe_path(api, info, role, path));
    }
    discovered.sort_by(|left, right| {
        left.role
            .cmp(&right.role)
            .then_with(|| left.path.as_bytes().cmp(right.path.as_bytes()))
    });
    discovered
}

fn interface_candidate(info: &DeviceInfo) -> bool {
    let vendor_usage = info.usage_page() == VENDOR_USAGE_PAGE && info.usage() == VENDOR_USAGE;
    vendor_usage
        || info.interface_number() == 3
        || info.interface_number() == -1
        || info.usage_page() == 0
        || info.usage_page() == LEGACY_VENDOR_USAGE_PAGE
}

fn probe_path(
    api: &HidApi,
    info: &DeviceInfo,
    role: DeviceRole,
    path: CString,
) -> DiscoveredHidDevice {
    let mut discovered = DiscoveredHidDevice {
        role,
        product_id: info.product_id(),
        path: path.clone(),
        serial: info.serial_number().map(str::to_owned),
        manufacturer: info.manufacturer_string().map(str::to_owned),
        product: info.product_string().map(str::to_owned),
        interface_number: info.interface_number(),
        usage_page: info.usage_page(),
        usage: info.usage(),
        descriptor_len: None,
        has_vendor_usage: false,
        report_sizes: Vec::new(),
        descriptor_verified: false,
        open_error: None,
    };
    match api.open_path(info.path()) {
        Ok(device) => match read_report_descriptor(&device, info.path()) {
            Ok(descriptor) => {
                discovered.descriptor_len = Some(descriptor.len());
                discovered.has_vendor_usage = protocol::has_vendor_usage(&descriptor);
                match protocol::parse_report_sizes(&descriptor) {
                    Ok(sizes) => {
                        discovered.descriptor_verified = discovered.has_vendor_usage
                            && sizes.iter().any(|size| {
                                channel_for_report_id(role, size.report_id).is_some()
                                    && size.has_vendor_io()
                            });
                        discovered.report_sizes = sizes;
                    }
                    Err(error) => discovered.open_error = Some(error.to_string()),
                }
            }
            Err(error) => discovered.open_error = Some(error.to_string()),
        },
        Err(error) => discovered.open_error = Some(error.to_string()),
    }
    discovered
}

fn select_channel_path<'a>(
    report_id: u8,
    paths: impl Iterator<Item = (bool, &'a [u8])>,
) -> Option<usize> {
    paths
        .enumerate()
        .filter_map(|(index, (verified, ids))| {
            let rank = if ids.contains(&report_id) {
                if verified {
                    0
                } else {
                    1
                }
            } else if !verified && ids.is_empty() {
                // Unknown descriptor: retain a diagnostic fallback, but
                // never route to a verified collection for another channel.
                2
            } else {
                return None;
            };
            Some((rank, index))
        })
        .min()
        .map(|(_, index)| index)
}

/// Read the report descriptor through hidapi, then through Linux sysfs.
fn read_report_descriptor(device: &HidDevice, path: &CStr) -> Result<Vec<u8>, TransportError> {
    let mut buffer = [0u8; 4096];
    if let Ok(length) = device.get_report_descriptor(&mut buffer) {
        if length > 0 && length <= buffer.len() {
            return Ok(buffer[..length].to_vec());
        }
    }
    if let Some(bytes) = sysfs_report_descriptor(&PathBuf::from(path.to_string_lossy().as_ref()))? {
        return Ok(bytes);
    }
    Err(TransportError::DescriptorUnavailable)
}

/// Read `/sys/class/hidraw/<name>/device/report_descriptor` for a `/dev/hidrawN`
/// path. Returns `Ok(None)` for non-hidraw paths and non-Linux hosts.
pub fn sysfs_report_descriptor(device_path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    let Some(name) = device_path.file_name().and_then(|name| name.to_str()) else {
        return Ok(None);
    };
    if !name.starts_with("hidraw") || !name[6..].bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    read_hidraw_class_descriptor(name)
}

#[cfg(target_os = "linux")]
fn read_hidraw_class_descriptor(name: &str) -> std::io::Result<Option<Vec<u8>>> {
    let path = Path::new(HIDRAW_CLASS)
        .join(name)
        .join("device/report_descriptor");
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(not(target_os = "linux"))]
fn read_hidraw_class_descriptor(_name: &str) -> std::io::Result<Option<Vec<u8>>> {
    Ok(None)
}

impl HidTransport {
    /// Discover and open exactly one physical device per attached role.
    pub fn open(selection: DeviceSelection) -> Result<Self, TransportError> {
        let api = HidApi::new()?;
        Self::open_with_api(&api, selection)
    }

    /// Open against an existing [`HidApi`] instance. Useful for discovery
    /// previews and for tests with a mock api.
    pub fn open_with_api(api: &HidApi, selection: DeviceSelection) -> Result<Self, TransportError> {
        let discovered = discover_with(api);
        Self::attach(api, discovered, selection)
    }

    /// Attach using an already-completed discovery result.
    pub fn from_discovered(
        discovered: Vec<DiscoveredHidDevice>,
        selection: DeviceSelection,
    ) -> Result<Self, TransportError> {
        let api = HidApi::new()?;
        Self::attach(&api, discovered, selection)
    }

    fn attach(
        api: &HidApi,
        discovered: Vec<DiscoveredHidDevice>,
        selection: DeviceSelection,
    ) -> Result<Self, TransportError> {
        let mut devices = Vec::new();
        for role in [DeviceRole::Headset, DeviceRole::Dongle] {
            let wanted = selection.serial_for(role);
            let mut candidates: Vec<&DiscoveredHidDevice> = discovered
                .iter()
                .filter(|device| device.role == role)
                .filter(|device| match wanted {
                    Some(serial) => device.serial.as_deref() == Some(serial),
                    None => true,
                })
                .collect();
            if candidates.is_empty() {
                continue;
            }
            let serials: BTreeSet<Option<&str>> = candidates
                .iter()
                .map(|device| device.serial.as_deref())
                .collect();
            if serials.len() > 1 {
                return Err(TransportError::Ambiguous(role));
            }
            candidates.sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
            let mut paths = Vec::new();
            let mut failures = Vec::new();
            // Keep secondary collection paths even when only the main
            // collection's descriptor could be verified. Choose per channel.
            for candidate in &candidates {
                match api.open_path(&candidate.path) {
                    Ok(device) => paths.push(OpenPath {
                        path: candidate.path.clone(),
                        descriptor_verified: candidate.descriptor_verified,
                        report_ids: candidate
                            .report_sizes
                            .iter()
                            .filter(|size| size.has_vendor_io())
                            .map(|size| size.report_id)
                            .collect(),
                        device,
                    }),
                    Err(error) => {
                        let detail = match &candidate.open_error {
                            Some(previous) => format!("{error}; descriptor probe: {previous}"),
                            None => error.to_string(),
                        };
                        failures.push(format!("{}: {detail}", candidate.path_display()));
                    }
                }
            }
            if paths.is_empty() {
                return Err(TransportError::NoUsablePath {
                    role,
                    detail: failures.join("; "),
                });
            }
            devices.push(OpenDevice {
                role,
                serial: paths_serial(&candidates),
                paths,
            });
        }
        Ok(Self {
            devices,
            trace: None,
        })
    }

    /// Install or clear a raw-report trace sink.
    pub fn set_trace(&mut self, trace: Option<TraceCallback>) {
        self.trace = trace;
    }

    pub fn attached(&self) -> Vec<DeviceRole> {
        let mut roles: Vec<DeviceRole> = self.devices.iter().map(|device| device.role).collect();
        roles.sort();
        roles
    }

    pub fn is_attached(&self, role: DeviceRole) -> bool {
        self.devices.iter().any(|device| device.role == role)
    }

    pub fn serial(&self, role: DeviceRole) -> Option<&str> {
        self.devices
            .iter()
            .find(|device| device.role == role)
            .and_then(|device| device.serial.as_deref())
    }

    /// Open paths per role, including redundant collection paths.
    pub fn path_count(&self) -> usize {
        self.devices.iter().map(|device| device.paths.len()).sum()
    }

    /// Human-readable paths currently open.
    pub fn path_displays(&self) -> Vec<String> {
        self.devices
            .iter()
            .flat_map(|device| {
                device
                    .paths
                    .iter()
                    .map(|path| path.path.to_string_lossy().into_owned())
            })
            .collect()
    }

    /// Channels exposed by the verified descriptors of one role.
    pub fn available_channels(&self, role: DeviceRole) -> Vec<Channel> {
        let mut channels = Vec::new();
        if let Some(device) = self.devices.iter().find(|device| device.role == role) {
            for path in &device.paths {
                for report_id in &path.report_ids {
                    if let Some(channel) = channel_for_report_id(role, *report_id) {
                        if !channels.contains(&channel) {
                            channels.push(channel);
                        }
                    }
                }
            }
        }
        channels
    }

    fn route(&self, channel: Channel) -> Result<(usize, usize), TransportError> {
        let role = channel.role();
        let (device_index, device) = self
            .devices
            .iter()
            .enumerate()
            .find(|(_, device)| device.role == role)
            .ok_or(TransportError::NotAttached(role))?;
        let path_index = select_channel_path(
            channel.report_id(),
            device
                .paths
                .iter()
                .map(|path| (path.descriptor_verified, path.report_ids.as_slice())),
        )
        .ok_or(TransportError::ChannelNotExposed(channel))?;
        Ok((device_index, path_index))
    }

    fn emit(&mut self, event: TraceEvent) {
        if let Some(trace) = self.trace.as_mut() {
            trace(&event);
        }
    }

    fn write_report(
        &mut self,
        channel: Channel,
        report: &[u8; REPORT_SIZE],
    ) -> Result<(), TransportError> {
        let (device_index, path_index) = self.route(channel)?;
        let written = self.devices[device_index].paths[path_index]
            .device
            .write(report)?;
        // Some backends report success as 0; the Linux hidraw path returns 64.
        if written != 0 && written != REPORT_SIZE {
            return Err(TransportError::ShortWrite {
                written,
                expected: REPORT_SIZE,
            });
        }
        self.emit(TraceEvent {
            direction: Direction::Out,
            channel,
            report: *report,
            note: None,
        });
        Ok(())
    }

    fn read_report(
        &mut self,
        channel: Channel,
        timeout_ms: i32,
    ) -> Result<Option<Vec<u8>>, TransportError> {
        let (device_index, path_index) = self.route(channel)?;
        let mut buffer = [0u8; REPORT_SIZE];
        let count = match self.devices[device_index].paths[path_index]
            .device
            .read_timeout(&mut buffer, timeout_ms.max(1))
        {
            Ok(count) => count,
            Err(HidError::IoError { error })
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                0
            }
            Err(error) => return Err(TransportError::Hid(error)),
        };
        if count == 0 {
            return Ok(None);
        }
        if count > REPORT_SIZE {
            return Err(TransportError::OversizedRead(count));
        }
        let mut report = [0u8; REPORT_SIZE];
        report[..count].copy_from_slice(&buffer[..count]);
        self.emit(TraceEvent {
            direction: Direction::In,
            channel,
            report,
            note: None,
        });
        // Padding is only for trace display. Decoders must see the actual
        // read length so a truncated payload cannot become invented zeros.
        Ok(Some(buffer[..count].to_vec()))
    }

    fn drain(&mut self, channel: Channel) -> Result<(), TransportError> {
        for _ in 0..64 {
            if self.read_report(channel, 1)?.is_none() {
                return Ok(());
            }
        }
        Err(TransportError::InputNeverQuiet(channel))
    }

    fn exchange_frame<F>(
        &mut self,
        request: &Frame,
        matches: F,
        timeout: Duration,
    ) -> Result<Frame, TransportError>
    where
        F: Fn(&Frame) -> bool,
    {
        let channel = request.channel();
        self.drain(channel)?;
        let report = request.encode()?;
        self.write_report(channel, &report)?;
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(TransportError::Timeout {
                    channel,
                    command: request.command(),
                    timeout_ms: timeout.as_millis() as u64,
                });
            }
            let remaining = deadline - now;
            let slice_ms = remaining
                .min(Duration::from_millis(READ_SLICE_MS as u64))
                .as_millis()
                .max(1) as i32;
            let Some(incoming) = self.read_report(channel, slice_ms)? else {
                continue;
            };
            // Unrelated or malformed traffic is ignored, as the official app
            // does; only a matching command and shape answers the request.
            if let Ok(reply) = decode(&incoming) {
                if reply.is_reply_to(request) && matches(&reply) {
                    return Ok(reply);
                }
            }
        }
    }

    /// Send a typed request and wait for a matching reply. The request's
    /// type fixes its channel; see [`Request`].
    pub fn transact<F>(
        &mut self,
        request: impl Into<Request>,
        matches: F,
    ) -> Result<Frame, TransportError>
    where
        F: Fn(&Frame) -> bool,
    {
        let frame = request.into().frame();
        let timeout = timeout_for(frame.channel());
        self.exchange_frame(&frame, matches, timeout)
    }

    fn request_ack(&mut self, request: Request) -> Result<Ack, TransportError> {
        let reply = self.transact(request, |reply| decode_ack(reply).is_ok())?;
        let ack = decode_ack(&reply)?;
        if !ack.is_success() {
            return Err(TransportError::DeviceRejected {
                channel: request.channel(),
                command: request.command(),
                status: ack.status,
            });
        }
        Ok(ack)
    }

    fn write_only(&mut self, frame: &Frame) -> Result<DeliveryReport, TransportError> {
        let report = frame.encode()?;
        match self.write_report(frame.channel(), &report) {
            Ok(()) => Ok(DeliveryReport::Sent {
                note: "written without waiting for a reply",
            }),
            Err(TransportError::Hid(error)) => Ok(DeliveryReport::WriteFailed {
                error: error.to_string(),
            }),
            Err(error) => Err(error),
        }
    }

    /// Send a disruptive request and observe a reply only if one arrives before
    /// the bounded wait expires. Never retries and never requires an ACK.
    fn send_disruptive(&mut self, frame: &Frame) -> Result<DeliveryReport, TransportError> {
        self.drain(frame.channel())?;
        let report = frame.encode()?;
        match self.write_report(frame.channel(), &report) {
            Ok(()) => {}
            Err(TransportError::Hid(error)) => {
                // A write error can still mean partial delivery.
                return Ok(DeliveryReport::WriteFailed {
                    error: error.to_string(),
                });
            }
            Err(error) => return Err(error),
        }
        observe_disruptive_reply(frame, Duration::from_millis(2_000), |slice_ms| {
            self.read_report(frame.channel(), slice_ms)
        })
    }

    fn query_combined_info(&mut self, role: DeviceRole) -> Result<CombinedInfo, TransportError> {
        let request = Request::Main(role, MainRequest::CombinedInfo);
        let reply = self.transact(request, |reply| reply.payload().len() == 9)?;
        Ok(decode_combined_info(&reply)?)
    }

    fn query_mac(&mut self, role: DeviceRole) -> Result<MacAddress, TransportError> {
        let request = Request::Main(role, MainRequest::MacAddress);
        let reply = self.transact(request, |reply| reply.payload().len() == 6)?;
        Ok(decode_mac(&reply)?)
    }

    /// Acknowledged main-channel setting on `role`.
    fn main_ack(&mut self, role: DeviceRole, request: MainRequest) -> Result<Ack, TransportError> {
        self.request_ack(Request::Main(role, request))
    }

    /// Disruptive main-channel request on `role`.
    fn main_disruptive(
        &mut self,
        role: DeviceRole,
        request: MainRequest,
    ) -> Result<DeliveryReport, TransportError> {
        self.send_disruptive(&request.frame(role))
    }

    // ---------------------------------------------------------------------
    // Telemetry
    // ---------------------------------------------------------------------

    /// Headset status and MAC. Device presence is required; an
    /// unanswered query becomes a [`TelemetryIssue`] rather than a hard error.
    pub fn refresh_headset_telemetry(&mut self) -> Result<HeadsetTelemetry, TransportError> {
        if !self.is_attached(DeviceRole::Headset) {
            return Err(TransportError::NotAttached(DeviceRole::Headset));
        }
        let mut telemetry = HeadsetTelemetry::default();
        match self.query_combined_info(DeviceRole::Headset) {
            Ok(info) => telemetry.info = Some(info),
            Err(error) => telemetry
                .issues
                .push(TelemetryIssue::new(TelemetryField::DeviceStatus, error)),
        }
        match self.query_mac(DeviceRole::Headset) {
            Ok(mac) => telemetry.mac = Some(mac),
            Err(error) => telemetry
                .issues
                .push(TelemetryIssue::new(TelemetryField::MacAddress, error)),
        }
        Ok(telemetry)
    }

    /// Dongle telemetry, valid both standalone/unlinked and RF-linked.
    ///
    /// The dongle-local version is queried independently, so a dongle that
    /// drops wireless replies because `host_type != 1` still yields its own
    /// firmware identity. An unlinked dongle's zero battery byte is not 0 %;
    /// [`DongleTelemetry::link`] says how to read it.
    ///
    /// `D0 02` is answered by the dongle only while the RF link is up (it
    /// then returns the linked headset's MAC); with the link down the request
    /// is forwarded over RF and never answered on USB. It is therefore skipped
    /// when `D0 00` reports no link, and still tried when `D0 00` itself failed.
    pub fn refresh_dongle_telemetry(&mut self) -> Result<DongleTelemetry, TransportError> {
        if !self.is_attached(DeviceRole::Dongle) {
            return Err(TransportError::NotAttached(DeviceRole::Dongle));
        }
        let mut telemetry = DongleTelemetry::default();
        match self.query_combined_info(DeviceRole::Dongle) {
            Ok(info) => {
                telemetry.link = if info.rf_connected() {
                    LinkState::Linked
                } else {
                    LinkState::Unlinked
                };
                telemetry.info = Some(info);
            }
            Err(error) => telemetry
                .issues
                .push(TelemetryIssue::new(TelemetryField::DeviceStatus, error)),
        }
        if telemetry.link != LinkState::Unlinked {
            match self.query_mac(DeviceRole::Dongle) {
                Ok(mac) => telemetry.mac = Some(mac),
                Err(error) => telemetry
                    .issues
                    .push(TelemetryIssue::new(TelemetryField::MacAddress, error)),
            }
        }
        match self.dongle_version() {
            Ok(version) => telemetry.firmware = Some(version),
            Err(error) => telemetry
                .issues
                .push(TelemetryIssue::new(TelemetryField::DongleFirmware, error)),
        }
        Ok(telemetry)
    }

    // ---------------------------------------------------------------------
    // Main-channel controls
    // ---------------------------------------------------------------------

    /// Prompt volume `0..=15` (command `07`).
    pub fn set_prompt_volume(
        &mut self,
        role: DeviceRole,
        volume: PromptVolume,
    ) -> Result<Ack, TransportError> {
        self.main_ack(role, MainRequest::SetPromptVolume(volume))
    }

    /// Auto-off timer (command `04`).
    pub fn set_auto_off(
        &mut self,
        role: DeviceRole,
        timer: AutoOffTimer,
    ) -> Result<Ack, TransportError> {
        self.main_ack(role, MainRequest::SetAutoOff(timer))
    }

    /// Onboard sound selector (command `06 00` flat table 4 / `06 01` table 0 or 1).
    pub fn set_onboard_sound_gate(
        &mut self,
        role: DeviceRole,
        gate: OnboardSoundGate,
    ) -> Result<Ack, TransportError> {
        self.set_sound(role, SoundControl::Gate(gate))
    }

    /// Prompt-tone trigger (command `06 02` / `06 03`); does not switch the
    /// onboard EQ on the G3 Wireless firmware.
    pub fn set_sound_mode(
        &mut self,
        role: DeviceRole,
        mode: SoundMode,
    ) -> Result<Ack, TransportError> {
        self.set_sound(role, SoundControl::Mode(mode))
    }

    /// Any command-`06` value.
    pub fn set_sound(
        &mut self,
        role: DeviceRole,
        sound: SoundControl,
    ) -> Result<Ack, TransportError> {
        self.main_ack(role, MainRequest::SetSound(sound))
    }

    /// Connection-mode transition (command `0B`). May remove the current USB
    /// interface. The tested transition returned an unrelated message and
    /// disconnected, so this is send-and-observe only.
    pub fn set_connection_mode(
        &mut self,
        role: DeviceRole,
        mode: ConnectionMode,
    ) -> Result<DeliveryReport, TransportError> {
        self.main_disruptive(role, MainRequest::SetConnectionMode(mode))
    }

    /// Pairing entry (command `0A`) on one side of the USB flow.
    pub fn enter_pairing(&mut self, role: DeviceRole) -> Result<DeliveryReport, TransportError> {
        self.main_disruptive(role, MainRequest::EnterPairing)
    }

    /// Bluetooth bond clear (`08 00`). Delivery is not evidence that bonds were
    /// erased; the device may disconnect without an ACK.
    pub fn clear_bluetooth_bonds(
        &mut self,
        role: DeviceRole,
    ) -> Result<DeliveryReport, TransportError> {
        self.main_disruptive(role, MainRequest::Reset(ResetScope::BluetoothBonds))
    }

    /// Factory reset over the main channel (`08 01`). The device disconnects
    /// without an ACK; erasure and default restoration remain unverified.
    pub fn factory_reset(&mut self, role: DeviceRole) -> Result<DeliveryReport, TransportError> {
        self.main_disruptive(role, MainRequest::Reset(ResetScope::FactoryDefaults))
    }

    /// Hand one device to the bootloader (command `03`). It re-enumerates as
    /// `4C4A:3442`; select storage separately.
    pub fn enter_bootloader(&mut self, role: DeviceRole) -> Result<DeliveryReport, TransportError> {
        self.main_disruptive(role, MainRequest::EnterUboot)
    }

    // ---------------------------------------------------------------------
    // Dongle-local controls
    // ---------------------------------------------------------------------

    /// Dongle-local firmware (report `02`, command `83`), independent of the
    /// headset link and of the dongle's command-`00` version echo.
    pub fn dongle_version(&mut self) -> Result<DongleFirmwareVersion, TransportError> {
        let reply = self.transact(LocalRequest::DongleVersion, |reply| {
            !reply.payload().is_empty()
        })?;
        Ok(decode_dongle_version(&reply)?)
    }

    /// Dongle-local read-only record (`80`, firmware label
    /// `CMD_GET_DEVICE_MAC`). Raw only; field semantics are not established.
    pub fn dongle_device_record(&mut self) -> Result<DongleDeviceRecord, TransportError> {
        let reply = self.transact(LocalRequest::DongleRecord, |reply| {
            reply.payload().len() >= 2
        })?;
        Ok(decode_dongle_record(&reply)?)
    }

    /// Dongle-local factory reset (`82`). The observed reply is status `01`
    /// followed by a USB disconnect and re-enumeration; the whole-flash erase
    /// remains unproven. Do not retry automatically.
    pub fn dongle_factory_reset(&mut self) -> Result<DeliveryReport, TransportError> {
        self.send_disruptive(&LocalRequest::DongleFactoryReset.frame())
    }

    // ---------------------------------------------------------------------
    // Headset lighting (report ED)
    // ---------------------------------------------------------------------

    /// Read the lighting status (`ED 00`).
    pub fn read_lighting_state(&mut self) -> Result<LightingState, TransportError> {
        let reply = self.transact(LightingRequest::GetLighting, |reply| {
            matches!(reply.payload().len(), 7 | 8)
        })?;
        Ok(decode_lighting_state(&reply)?)
    }

    /// Enable or disable headset lighting (`ED 02`), remembering the mode.
    pub fn set_lighting_enabled(&mut self, enabled: bool) -> Result<Ack, TransportError> {
        self.request_ack(LightingRequest::SetLightingEnabled(enabled).into())
    }

    /// Write a complete lighting state (`ED 0F`) to the **headset**.
    ///
    /// The dongle shares report ID `ED` but its `0F` handler mutates
    /// association state. [`LightingRequest`] encodes only to the headset
    /// lighting channel, so this cannot be routed to the dongle.
    pub fn set_lighting(&mut self, write: LightingWrite) -> Result<Ack, TransportError> {
        self.request_ack(LightingRequest::SetLighting(write).into())
    }

    // ---------------------------------------------------------------------
    // Binding verification
    // ---------------------------------------------------------------------

    /// Query the dongle's link state and MAC, optionally checking the MAC
    /// against an expected headset address.
    pub fn verify_link(
        &mut self,
        expected_mac: Option<MacAddress>,
    ) -> Result<LinkVerification, TransportError> {
        let info = self.query_combined_info(DeviceRole::Dongle)?;
        let mac = self.query_mac(DeviceRole::Dongle).ok();
        let mac_matches_expected = match (expected_mac, mac) {
            (Some(expected), Some(actual)) => Some(expected == actual),
            _ => None,
        };
        Ok(LinkVerification {
            info,
            mac,
            mac_matches_expected,
        })
    }

    /// Begin the two-sided pairing flow: flush both devices, then send `0A` to
    /// the headset and to the dongle without draining in between. Success is
    /// judged later by [`Self::verify_link`], never by these writes.
    pub fn start_binding(&mut self) -> Result<BindingStart, TransportError> {
        if !self.is_attached(DeviceRole::Headset) {
            return Err(TransportError::NotAttached(DeviceRole::Headset));
        }
        if !self.is_attached(DeviceRole::Dongle) {
            return Err(TransportError::NotAttached(DeviceRole::Dongle));
        }
        let headset_mac = self.query_mac(DeviceRole::Headset).ok();
        self.drain(Channel::Headset)?;
        self.drain(Channel::Dongle)?;
        let headset_frame = MainRequest::EnterPairing.frame(DeviceRole::Headset);
        let dongle_frame = MainRequest::EnterPairing.frame(DeviceRole::Dongle);
        let headset = self.write_only(&headset_frame)?;
        let dongle = self.write_only(&dongle_frame)?;
        Ok(BindingStart {
            headset_mac,
            headset,
            dongle,
            note: "A write or ACK is not link proof. Reconnect normally and call verify_link: \
                   success requires a fresh link flag of 1 and the matching MAC.",
        })
    }
}

/// Observe only after the complete disruptive report has been written.
fn observe_disruptive_reply(
    frame: &Frame,
    timeout: Duration,
    mut read: impl FnMut(i32) -> Result<Option<Vec<u8>>, TransportError>,
) -> Result<DeliveryReport, TransportError> {
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Ok(DeliveryReport::NoReply);
        }
        let slice_ms = (deadline - now)
            .min(Duration::from_millis(READ_SLICE_MS as u64))
            .as_millis()
            .max(1) as i32;
        let incoming = match read(slice_ms) {
            // Reboot/detach after a successful write must not invite a retry.
            Err(TransportError::Hid(_) | TransportError::Io(_)) => {
                return Ok(DeliveryReport::Sent {
                    note: "written; device disconnected before acknowledgement",
                });
            }
            result => result?,
        };
        let Some(incoming) = incoming else {
            continue;
        };
        if let Ok(reply) = decode(&incoming) {
            if reply.is_reply_to(frame) {
                return Ok(match decode_ack(&reply) {
                    Ok(ack) => DeliveryReport::Acknowledged { status: ack.status },
                    Err(_) => DeliveryReport::NoReply,
                });
            }
        }
    }
}

fn paths_serial(candidates: &[&DiscoveredHidDevice]) -> Option<String> {
    candidates.iter().find_map(|device| device.serial.clone())
}

fn timeout_for(channel: Channel) -> Duration {
    match channel {
        Channel::DongleLocal => Duration::from_millis(LOCAL_TIMEOUT_MS),
        Channel::Headset | Channel::Dongle | Channel::HeadsetLighting => {
            Duration::from_millis(DEFAULT_TIMEOUT_MS)
        }
    }
}

/// One failed telemetry query, retained instead of aborting the whole refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryIssue {
    pub field: TelemetryField,
    /// Technical description for diagnostics.
    pub message: String,
}

impl TelemetryIssue {
    fn new(field: TelemetryField, error: TransportError) -> Self {
        let message = match error.hint() {
            Some(hint) => format!("{error} ({hint})"),
            None => error.to_string(),
        };
        Self { field, message }
    }
}

/// Headset snapshot. Missing fields mean "unknown", never "off".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeadsetTelemetry {
    pub info: Option<CombinedInfo>,
    pub mac: Option<MacAddress>,
    pub issues: Vec<TelemetryIssue>,
}

impl HeadsetTelemetry {
    pub fn battery_percent(&self) -> Option<u8> {
        self.info
            .as_ref()
            .filter(|info| info.status.battery_raw <= 100)
            .map(CombinedInfo::battery_percent)
    }
}

/// Whether the dongle currently reports an RF link.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LinkState {
    #[default]
    Unknown,
    Linked,
    Unlinked,
}

impl LinkState {
    pub fn is_linked(self) -> bool {
        matches!(self, Self::Linked)
    }
}

/// Dongle snapshot, valid standalone/unlinked and RF-linked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DongleTelemetry {
    pub link: LinkState,
    pub info: Option<CombinedInfo>,
    pub mac: Option<MacAddress>,
    /// Dongle-local firmware, independent of the wireless link.
    pub firmware: Option<DongleFirmwareVersion>,
    pub issues: Vec<TelemetryIssue>,
}

impl DongleTelemetry {
    pub fn rf_connected(&self) -> bool {
        self.link.is_linked()
    }

    /// True when the dongle answered but reports no RF link.
    pub fn standalone(&self) -> bool {
        self.link == LinkState::Unlinked
    }
}

/// Outcome of a write whose reply is optional by protocol design.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryReport {
    Acknowledged { status: u8 },
    Sent { note: &'static str },
    NoReply,
    WriteFailed { error: String },
}

impl DeliveryReport {
    pub fn is_delivered(&self) -> bool {
        matches!(self, Self::Acknowledged { .. } | Self::Sent { .. })
    }

    pub fn note(&self) -> &'static str {
        match self {
            Self::Acknowledged { .. } => {
                "Transport acknowledgement only; not a readback of the new state."
            }
            Self::Sent { .. } => "Written; no acknowledgement is defined for this operation.",
            Self::NoReply => {
                "No reply. The operation may still have run; never retry automatically."
            }
            Self::WriteFailed { .. } => {
                "The write failed and may still have been partially delivered. Reconnect and \
                 inspect status instead of retrying automatically."
            }
        }
    }
}

/// Result of [`HidTransport::verify_link`]. A MAC without link flag 1 is not
/// proof; a link flag without the expected MAC is not proof either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkVerification {
    pub info: CombinedInfo,
    pub mac: Option<MacAddress>,
    pub mac_matches_expected: Option<bool>,
}

impl LinkVerification {
    pub fn rf_connected(&self) -> bool {
        self.info.rf_connected()
    }

    pub fn verdict(&self) -> BindingVerdict {
        if !self.rf_connected() {
            BindingVerdict::NotLinked
        } else {
            match self.mac_matches_expected {
                Some(true) => BindingVerdict::Verified,
                Some(false) => BindingVerdict::MacMismatch,
                None => BindingVerdict::MacUnknown,
            }
        }
    }
}

/// Binding evidence classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingVerdict {
    Verified,
    NotLinked,
    MacMismatch,
    MacUnknown,
}

impl BindingVerdict {
    pub fn is_verified(self) -> bool {
        matches!(self, Self::Verified)
    }
}

/// Reports from the two writes of [`HidTransport::start_binding`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingStart {
    pub headset_mac: Option<MacAddress>,
    pub headset: DeliveryReport,
    pub dongle: DeliveryReport,
    pub note: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_selection_is_per_channel_and_preserves_unknown_secondary_paths() {
        let main = [Channel::Headset.report_id()];
        let lighting = [Channel::HeadsetLighting.report_id()];
        let paths = [
            (false, &lighting[..]),
            (true, &main[..]),
            (true, &lighting[..]),
        ];
        assert_eq!(select_channel_path(main[0], paths.into_iter()), Some(1));
        assert_eq!(select_channel_path(lighting[0], paths.into_iter()), Some(2));
        let partial = [(true, &main[..]), (false, &[][..])];
        assert_eq!(
            select_channel_path(lighting[0], partial.into_iter()),
            Some(1)
        );
        assert_eq!(
            select_channel_path(lighting[0], [(true, &main[..])].into_iter()),
            None
        );
    }

    #[test]
    fn disruptive_disconnect_after_write_is_delivered_not_a_write_error() {
        for (channel, command) in [
            (Channel::Headset, 0x03),
            (Channel::Headset, 0x08),
            (Channel::Headset, 0x0A),
            (Channel::Headset, 0x0B),
            (Channel::DongleLocal, 0x82),
        ] {
            let frame = Frame::new(channel, command, vec![]).unwrap();
            let outcome = observe_disruptive_reply(&frame, Duration::from_secs(1), |_| {
                Err(TransportError::Hid(HidError::HidApiError {
                    message: "device disconnected".to_owned(),
                }))
            })
            .unwrap();
            assert!(matches!(outcome, DeliveryReport::Sent { .. }));
            assert!(outcome.is_delivered());
        }
    }

    #[test]
    fn disruptive_observation_does_not_hide_non_io_errors() {
        let frame = Frame::new(Channel::Headset, 0x03, vec![]).unwrap();
        let result = observe_disruptive_reply(&frame, Duration::from_secs(1), |_| {
            Err(TransportError::ChannelNotExposed(Channel::Headset))
        });
        assert!(matches!(result, Err(TransportError::ChannelNotExposed(_))));
    }

    #[test]
    fn invalid_battery_is_unknown_even_in_manually_constructed_telemetry() {
        let frame = Frame::new(Channel::Headset, 0x00, vec![1, 80, 2, 1, 1, 4, 1, 0, 8]).unwrap();
        let mut info = decode_combined_info(&frame).unwrap();
        info.status = protocol::WirelessStatus::new(true, 255, 2);
        let telemetry = HeadsetTelemetry {
            info: Some(info),
            ..HeadsetTelemetry::default()
        };
        assert_eq!(telemetry.battery_percent(), None);
    }

    #[test]
    fn link_verification_requires_both_link_and_mac() {
        let payload = vec![1u8, 80, 2, 1, 1, 4, 1, 0, 8];
        let info =
            decode_combined_info(&Frame::new(Channel::Dongle, 0x00, payload).expect("frame"))
                .expect("info");
        let expected = MacAddress::new([0xC8, 0x24, 0x78, 0x8D, 0x23, 0xD7]);
        let verified = LinkVerification {
            info: info.clone(),
            mac: Some(expected),
            mac_matches_expected: Some(true),
        };
        assert_eq!(verified.verdict(), BindingVerdict::Verified);
        assert!(verified.verdict().is_verified());

        let mismatch = LinkVerification {
            info: info.clone(),
            mac: Some(MacAddress::new([1, 2, 3, 4, 5, 6])),
            mac_matches_expected: Some(false),
        };
        assert_eq!(mismatch.verdict(), BindingVerdict::MacMismatch);

        let mac_only = LinkVerification {
            info: info.clone(),
            mac: Some(expected),
            mac_matches_expected: None,
        };
        assert_eq!(mac_only.verdict(), BindingVerdict::MacUnknown);

        let unlinked_info = decode_combined_info(
            &Frame::new(Channel::Dongle, 0x00, vec![0u8; 9]).expect("frame"),
        )
        .expect("info");
        let unlinked = LinkVerification {
            info: unlinked_info,
            mac: Some(expected),
            mac_matches_expected: Some(true),
        };
        assert_eq!(unlinked.verdict(), BindingVerdict::NotLinked);
    }

    #[test]
    fn sysfs_descriptor_path_only_accepts_hidraw_names() {
        assert!(sysfs_report_descriptor(Path::new("/dev/hidraw0")).is_ok());
        assert!(sysfs_report_descriptor(Path::new("/dev/input/event3"))
            .expect("non-hidraw")
            .is_none());
        assert!(sysfs_report_descriptor(Path::new("/dev/hidrawX"))
            .expect("invalid name")
            .is_none());
    }
}
