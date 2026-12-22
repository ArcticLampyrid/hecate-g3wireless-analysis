//! Cross-platform Bluetooth transport for the EDIFIER v2 control channel.
//!
//! Two links carry the same frame from [super::protocol]:
//!
//! - **RFCOMM** on the vendor service. Preferred: it is the link every captured
//!   setting exchange used. One `socket2` backend opens an AF_BLUETOOTH
//!   (Linux) or AF_BTH (Windows) stream with a bounded connect; only the
//!   socket address layout is platform code.
//! - **BLE GATT** through bluetoothctl, because PDU-level GATT access needs a
//!   D-Bus client the current dependency set does not include. Notifications are
//!   collected from the scripted session. This path is experimental: the classic
//!   RFCOMM link is the supported one.
//!
//! Linux discovery reads BlueZ `org.bluez.Device1` objects (`Address`, `Name`,
//! `Alias`, `Paired`, `Connected`, `UUIDs`, `RSSI`) from the system D-Bus in one
//! `GetManagedObjects` call; the cached `UUIDs` identify the EDIFIER vendor
//! service even on a renamed headset. bluetoothctl is the fallback when the
//! bus or bluetoothd is unavailable, and Windows uses Get-PnpDevice; their
//! output is parsed with pure functions so the formats can be tested without
//! hardware. BlueZ exposes no remote SDP records over D-Bus, so nothing here
//! assumes an RFCOMM channel: the vendor record's channel is used when sdptool
//! can read it (and cached per address), otherwise the documented channel 10
//! is tried and reported as unresolved.
//!
//! [Client] serialises requests on one link, matches replies by command,
//! verifies every frame with the stream parser, keeps unmatched notifications
//! for the caller, and pairs each setter with an independent readback.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io;
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::protocol::{
    self, Ack, AudioState, BatteryLevel, Capabilities, Command, CustomEqBand, CustomEqSettings,
    EqGain, EqPreset, FirmwareVersion, Frame, FrameStreamParser, Gesture, GestureMapping,
    InputSource, MacAddress, PromptVolume, ProtocolError, Request, SceneMode, ShutdownTimer,
    DEFAULT_RFCOMM_CHANNEL, MAX_FRAME,
};

/// Reply budget for a query.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(1_500);
/// Budget for a setter whose reply is optional.
pub const OPTIONAL_REPLY_TIMEOUT: Duration = Duration::from_millis(450);
/// Wall-clock budget for an external helper such as bluetoothctl.
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(8);
/// Budget for one per-peer helper call during discovery.
#[cfg(target_os = "linux")]
const PEER_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Time a scripted GATT session stays open after the write, so notifications
/// that follow the ATT write can still be collected.
pub const GATT_LINGER: Duration = Duration::from_millis(1_200);
/// Poll interval while waiting for a reply or an external process.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Unmatched replies kept for the caller before the oldest is dropped.
const MAX_UNMATCHED: usize = 32;

/// Transport-level failure. [ProtocolError] stays separate so a malformed reply
/// is distinguishable from a missing device.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Protocol(#[from] ProtocolError),
    /// An external helper answered with an error or timed out.
    #[error("{tool}: {detail}")]
    External { tool: String, detail: String },
    /// An external helper is not installed on this host.
    #[error("{0} is not installed")]
    ToolMissing(String),
    /// No candidate peer could be found.
    #[error("no Bluetooth peer: {0}")]
    NoPeer(String),
    /// The backend does not implement this operation on this platform.
    #[error("{0} is not supported here")]
    NotSupported(&'static str),
    /// No reply arrived inside the budget.
    #[error("no reply to {command}")]
    Timeout { command: Command },
    /// The peer closed the link.
    #[error("Bluetooth link closed")]
    Disconnected,
}

/// Byte-stream link. Implementations must bound every wait themselves: the
/// client relies on WouldBlock/TimedOut instead of an unbounded read.
pub trait Transport: Send {
    /// Write one encoded frame.
    fn send(&mut self, frame: &[u8]) -> io::Result<()>;

    /// Read available bytes. Ok(0) means the peer closed the link;
    /// WouldBlock or TimedOut means the bounded wait expired.
    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize>;

    /// Receive within the remaining transaction budget. In-memory transports
    /// may use the default; blocking transports should honor this budget.
    fn recv_timeout(&mut self, buf: &mut [u8], _timeout: Duration) -> io::Result<usize> {
        self.recv(buf)
    }
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

/// One candidate control peer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Peer {
    pub address: MacAddress,
    pub name: Option<String>,
    pub paired: bool,
    pub connected: bool,
    /// Vendor RFCOMM channel when SDP could be read on this host.
    pub vendor_channel: Option<u8>,
    /// The host's cached service list (BlueZ `Device1.UUIDs`) names the
    /// EDIFIER classic vendor or BLE service UUID. This identifies a renamed
    /// headset without SDP, but carries no RFCOMM channel.
    pub vendor_uuid: bool,
    /// Signal strength from the last inquiry or advertisement, when reported.
    pub rssi: Option<i16>,
}

impl Peer {
    /// True when the host has evidence of the EDIFIER vendor service.
    pub fn has_vendor_service(&self) -> bool {
        self.vendor_channel.is_some() || self.vendor_uuid
    }
}

/// True for the classic vendor (`edf00000-…`) or BLE service UUID.
pub fn is_vendor_service_uuid(uuid: &str) -> bool {
    [
        protocol::VENDOR_CLASSIC_SERVICE_UUID,
        protocol::BLE_SERVICE_UUID,
    ]
    .iter()
    .any(|known| known.eq_ignore_ascii_case(uuid.trim()))
}

/// Result of resolving the vendor service on one peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VendorService {
    pub channel: u8,
    pub name: Option<String>,
    /// True when the channel came from SDP rather than the documented default.
    pub resolved: bool,
}

/// Peers known to this host.
///
/// Linux reads BlueZ `org.bluez.Device1` objects over the system D-Bus and
/// falls back to bluetoothctl when the bus or bluetoothd is unavailable.
/// Windows reads the PnP Bluetooth device list, where
/// the instance ID carries the address; that list shows devices the host knows
/// about, not a live RFCOMM link.
pub fn discover() -> Result<Vec<Peer>, TransportError> {
    backend::discover()
}

/// BLE advertisers seen by a bounded scan. Linux only: a BlueZ LE discovery
/// session over D-Bus, or `bluetoothctl scan le` when D-Bus is unavailable.
pub fn discover_ble_advertisers(scan: Duration) -> Result<Vec<Peer>, TransportError> {
    backend::discover_ble(scan)
}

/// Resolve the vendor RFCOMM channel through SDP.
///
/// Returns the documented default with resolved: false when the host has no
/// sdptool or the record cannot be read; the caller can then still connect and
/// report the uncertainty.
///
/// Resolved records are cached per address for the life of the process, so
/// discovery followed by a connect runs `sdptool` once. A failed connect should
/// call [forget_vendor_service] so the next attempt reads SDP again.
pub fn resolve_vendor_service(peer: MacAddress) -> Result<VendorService, TransportError> {
    if let Some(service) = sdp_cache().get(&peer) {
        return Ok(service.clone());
    }
    let service = backend::resolve_service(peer)?;
    if service.resolved {
        sdp_cache().insert(peer, service.clone());
    }
    Ok(service)
}

/// Drop the cached SDP record of `peer`.
pub fn forget_vendor_service(peer: MacAddress) {
    sdp_cache().remove(&peer);
}

fn sdp_cache() -> std::sync::MutexGuard<'static, BTreeMap<MacAddress, VendorService>> {
    static CACHE: Mutex<BTreeMap<MacAddress, VendorService>> = Mutex::new(BTreeMap::new());
    CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Open the vendor RFCOMM service.
///
/// On Windows the connect call blocks in Winsock; run it on a worker thread.
pub fn open(
    peer: MacAddress,
    channel: u8,
    timeout: Duration,
) -> Result<RfcommChannel, TransportError> {
    RfcommChannel::connect(peer, channel, timeout)
}

/// Discover a paired peer and open its vendor service.
pub fn open_default(timeout: Duration) -> Result<(Peer, RfcommChannel), TransportError> {
    let mut candidates: Vec<Peer> = discover()?.into_iter().filter(|peer| peer.paired).collect();
    if candidates.is_empty() {
        return Err(TransportError::NoPeer(
            "no paired device reported".to_string(),
        ));
    }
    candidates.sort_by_key(candidate_rank);
    let mut last_error = None;
    for peer in candidates.into_iter().take(4) {
        // An unreadable SDP record is not fatal: fall back to the documented
        // channel and let the connect attempt decide.
        let channel = resolve_vendor_service(peer.address)
            .map(|service| service.channel)
            .unwrap_or(DEFAULT_RFCOMM_CHANNEL);
        match RfcommChannel::connect(peer.address, channel, timeout) {
            Ok(channel) => return Ok((peer, channel)),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| TransportError::NoPeer("no connectable peer".to_string())))
}

fn candidate_rank(peer: &Peer) -> (u8, u8) {
    let name = peer
        .name
        .as_deref()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let preferred = if name.contains("hecate") || name.contains("g3") {
        0
    } else {
        1
    };
    let service = if peer.has_vendor_service() { 0 } else { 1 };
    (service, preferred)
}

// ---------------------------------------------------------------------------
// RFCOMM
// ---------------------------------------------------------------------------

/// Connected RFCOMM stream on the vendor service.
pub struct RfcommChannel {
    socket: backend::Socket,
    peer: MacAddress,
    channel: u8,
}

impl RfcommChannel {
    /// Connect with a bounded wait.
    pub fn connect(
        peer: MacAddress,
        channel: u8,
        timeout: Duration,
    ) -> Result<Self, TransportError> {
        let socket = backend::Socket::connect(peer, channel, timeout)?;
        Ok(Self {
            socket,
            peer,
            channel,
        })
    }

    /// Peer this link is bound to.
    pub fn peer(&self) -> MacAddress {
        self.peer
    }

    /// RFCOMM channel in use.
    pub fn channel(&self) -> u8 {
        self.channel
    }

    /// Adjust the per-read timeout.
    pub fn set_read_timeout(&mut self, timeout: Duration) -> Result<(), TransportError> {
        self.socket.set_read_timeout(timeout)?;
        Ok(())
    }
}

impl Transport for RfcommChannel {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.socket.write_all(frame)
    }

    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.socket.read(buf)
    }

    fn recv_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.socket.set_read_timeout(timeout)?;
        self.socket.read(buf)
    }
}

impl fmt::Debug for RfcommChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RfcommChannel")
            .field("peer", &self.peer)
            .field("channel", &self.channel)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// BLE GATT
// ---------------------------------------------------------------------------

/// BLE GATT link driven through a scripted bluetoothctl session.
///
/// **Experimental.** Enabling notifications, writing the request and collecting
/// the notification all happen in one bounded helper run, so each exchange
/// costs a process start. The RFCOMM link is the supported path; this backend
/// exists because the specification records working BLE exchanges and a host
/// without SPP access should still be able to read the device.
#[cfg(target_os = "linux")]
pub struct BleGatt {
    peer: MacAddress,
    adapter: Option<String>,
    pending: VecDeque<u8>,
    linger: Duration,
    timeout: Duration,
}

#[cfg(target_os = "linux")]
impl BleGatt {
    /// Target the LE endpoint address, which differs from the Classic address.
    pub fn new(peer: MacAddress) -> Self {
        Self {
            peer,
            adapter: None,
            pending: VecDeque::new(),
            linger: GATT_LINGER,
            timeout: TOOL_TIMEOUT,
        }
    }

    /// Pin the adapter, for hosts with more than one controller.
    pub fn with_adapter(mut self, adapter: impl Into<String>) -> Self {
        self.adapter = Some(adapter.into());
        self
    }

    /// How long the session stays open after the write.
    pub fn with_linger(mut self, linger: Duration) -> Self {
        self.linger = linger;
        self
    }

    fn session(&mut self, frame: &[u8]) -> io::Result<()> {
        let value = frame
            .iter()
            .map(|byte| format!("0x{byte:02x}"))
            .collect::<Vec<_>>()
            .join(",");
        let mut script = Vec::new();
        if let Some(adapter) = &self.adapter {
            script.push(format!("select {adapter}"));
        }
        script.push(format!("connect {}", self.peer));
        script.push("menu gatt".to_string());
        script.push(format!(
            "select-attribute {}",
            protocol::BLE_READ_NOTIFY_UUID
        ));
        script.push("notify on".to_string());
        script.push(format!("select-attribute {}", protocol::BLE_WRITE_UUID));
        script.push(format!(r#"write "{value}""#));
        let output = run_tool_with_input("bluetoothctl", &[], &script, self.linger, self.timeout)
            .map_err(|error| match error {
            TransportError::Io(io) => io,
            TransportError::ToolMissing(tool) => {
                io::Error::new(io::ErrorKind::NotFound, format!("{tool} is not installed"))
            }
            other => io::Error::other(other.to_string()),
        })?;
        self.pending
            .extend(parse_bluetoothctl_notifications(&output));
        Ok(())
    }
}

#[cfg(target_os = "linux")]
impl Transport for BleGatt {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.session(frame)
    }

    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "no GATT notification collected",
            ));
        }
        let take = buf.len().min(self.pending.len());
        for slot in buf.iter_mut().take(take) {
            *slot = self.pending.pop_front().expect("length checked");
        }
        Ok(take)
    }
}

#[cfg(target_os = "linux")]
impl fmt::Debug for BleGatt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BleGatt")
            .field("peer", &self.peer)
            .field("adapter", &self.adapter)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Offline / test transport
// ---------------------------------------------------------------------------

/// Transport backed by queued byte chunks.
///
/// Every written frame is recorded and every queued chunk is delivered at most
/// once, so tests can exercise partial frames, pipelined frames, silence and a
/// closed link without hardware.
#[derive(Debug, Default)]
pub struct MockTransport {
    writes: Vec<Vec<u8>>,
    replies: VecDeque<Vec<u8>>,
    closed: bool,
}

impl MockTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one chunk of reply bytes.
    pub fn with_reply(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.replies.push_back(bytes.into());
        self
    }

    /// Queue one chunk of reply bytes.
    pub fn queue(&mut self, bytes: impl Into<Vec<u8>>) {
        self.replies.push_back(bytes.into());
    }

    /// Make the link report a peer close.
    pub fn with_close(mut self) -> Self {
        self.closed = true;
        self
    }

    /// Encoded frames written so far.
    pub fn written(&self) -> &[Vec<u8>] {
        &self.writes
    }
}

impl Transport for MockTransport {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.writes.push(frame.to_vec());
        Ok(())
    }

    fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.closed {
            return Ok(0);
        }
        match self.replies.front_mut() {
            Some(chunk) => {
                let take = buf.len().min(chunk.len());
                buf[..take].copy_from_slice(&chunk[..take]);
                chunk.drain(..take);
                if chunk.is_empty() {
                    self.replies.pop_front();
                }
                Ok(take)
            }
            None => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "no buffered reply",
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// Readback
// ---------------------------------------------------------------------------

/// A requested value next to the value the device reported afterwards.
///
/// The specification treats the readback, never the acknowledgement, as the
/// evidence that a reversible setting took effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readback<T> {
    requested: T,
    observed: T,
}

impl<T> Readback<T> {
    pub fn new(requested: T, observed: T) -> Self {
        Self {
            requested,
            observed,
        }
    }

    pub fn requested(&self) -> &T {
        &self.requested
    }

    pub fn observed(&self) -> &T {
        &self.observed
    }

    pub fn into_parts(self) -> (T, T) {
        (self.requested, self.observed)
    }
}

impl<T: PartialEq> Readback<T> {
    /// Whether the device reported exactly the requested value.
    pub fn confirmed(&self) -> bool {
        self.requested == self.observed
    }
}

/// Custom-EQ result, which compares records and suffix separately because the
/// getter omits a suffix that is absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomEqApply {
    requested: CustomEqSettings,
    observed: CustomEqSettings,
}

impl CustomEqApply {
    pub fn requested(&self) -> &CustomEqSettings {
        &self.requested
    }

    pub fn observed(&self) -> &CustomEqSettings {
        &self.observed
    }

    /// Whether all four read-back records match the request.
    pub fn bands_confirmed(&self) -> bool {
        self.requested.bands_equal(&self.observed)
    }

    /// Whether the read-back suffix matches the request.
    pub fn suffix_confirmed(&self) -> bool {
        self.requested.preset_id == self.observed.preset_id
            && self.requested.name == self.observed.name
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// Serialised request/response client over one [Transport].
///
/// One instance owns one link and must be driven from one thread. Requests are
/// never pipelined: the headset has no sequence number, so replies are matched
/// by command and application code, and anything else is kept in
/// [Client::take_unmatched].
pub struct Client<T: Transport> {
    link: T,
    parser: FrameStreamParser,
    unmatched: VecDeque<Frame>,
    timeout: Duration,
    optional_timeout: Duration,
    buffer: Vec<u8>,
}

impl<T: Transport> Client<T> {
    /// Wrap an open link with the default budgets.
    pub fn new(link: T) -> Self {
        Self {
            link,
            parser: FrameStreamParser::new(),
            unmatched: VecDeque::new(),
            timeout: DEFAULT_TIMEOUT,
            optional_timeout: OPTIONAL_REPLY_TIMEOUT,
            buffer: vec![0u8; MAX_FRAME],
        }
    }

    /// Replace the query budget and the optional-reply budget.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self.optional_timeout = timeout.min(OPTIONAL_REPLY_TIMEOUT);
        self
    }

    /// Replace the budget used for setters whose reply is optional.
    pub fn with_optional_timeout(mut self, timeout: Duration) -> Self {
        self.optional_timeout = timeout;
        self
    }

    /// Borrow the link.
    pub fn link(&self) -> &T {
        &self.link
    }

    /// Recover the link, dropping buffered frames.
    pub fn into_inner(self) -> T {
        self.link
    }

    /// Frames that arrived while another command was awaited.
    pub fn unmatched(&self) -> &[Frame] {
        self.unmatched.as_slices().0
    }

    /// Take the unmatched frames collected so far.
    pub fn take_unmatched(&mut self) -> Vec<Frame> {
        self.unmatched.drain(..).collect()
    }

    fn keep_unmatched(&mut self, frame: Frame) {
        if self.unmatched.len() == MAX_UNMATCHED {
            self.unmatched.pop_front();
        }
        self.unmatched.push_back(frame);
        // Preserve the existing public slice API.
        self.unmatched.make_contiguous();
    }

    fn drain_buffered(&mut self) -> Result<(), TransportError> {
        while let Some(frame) = self.parser.next_frame()? {
            self.keep_unmatched(frame);
        }
        Ok(())
    }

    /// Send a request without waiting for a reply.
    pub fn send(&mut self, request: &Request) -> Result<(), TransportError> {
        let bytes = request.encode()?;
        self.drain_buffered()?;
        self.link.send(&bytes)?;
        Ok(())
    }

    /// Send a request and wait for its reply.
    pub fn exchange(&mut self, request: &Request) -> Result<Frame, TransportError> {
        self.send(request)?;
        let command = request.command();
        let selector = match request {
            Request::Gesture(gesture) => Some(gesture.byte()),
            _ => None,
        };
        match self.await_reply(command, self.timeout, selector)? {
            Some(frame) => Ok(frame),
            None => Err(TransportError::Timeout { command }),
        }
    }

    /// Send a setter and wait inside the optional budget.
    pub fn exchange_optional(
        &mut self,
        request: &Request,
    ) -> Result<Option<Frame>, TransportError> {
        self.send(request)?;
        self.await_reply(request.command(), self.optional_timeout, None)
    }

    fn await_reply(
        &mut self,
        command: Command,
        timeout: Duration,
        selector: Option<u8>,
    ) -> Result<Option<Frame>, TransportError> {
        let deadline = Instant::now() + timeout;
        loop {
            while let Some(frame) = self.parser.next_frame()? {
                if frame.command() == command
                    && frame.is_reply()
                    && selector.is_none_or(|value| frame.payload().first() == Some(&value))
                {
                    return Ok(Some(frame));
                }
                self.keep_unmatched(frame);
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            match self.link.recv_timeout(
                &mut self.buffer,
                deadline.saturating_duration_since(Instant::now()),
            ) {
                Ok(0) => return Err(TransportError::Disconnected),
                Ok(read) => {
                    let end = read.min(self.buffer.len());
                    self.parser.push(&self.buffer[..end]);
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.kind() == io::ErrorKind::TimedOut =>
                {
                    thread::sleep(
                        POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
                    );
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(TransportError::Io(error)),
            }
        }
    }

    // -- queries ------------------------------------------------------------

    /// C6 version.
    pub fn firmware_version(&mut self) -> Result<FirmwareVersion, TransportError> {
        let frame = self.exchange(&Request::FirmwareVersion)?;
        Ok(protocol::decode_firmware_version(&frame)?)
    }

    /// D0 battery percentage.
    pub fn battery_level(&mut self) -> Result<BatteryLevel, TransportError> {
        let frame = self.exchange(&Request::BatteryLevel)?;
        Ok(protocol::decode_battery_level(&frame)?)
    }

    /// C8 Classic address in display order.
    pub fn classic_mac(&mut self) -> Result<MacAddress, TransportError> {
        let frame = self.exchange(&Request::ClassicMac)?;
        Ok(protocol::decode_classic_mac(&frame)?)
    }

    /// C9 device name.
    pub fn device_name(&mut self) -> Result<String, TransportError> {
        let frame = self.exchange(&Request::DeviceName)?;
        Ok(protocol::decode_device_name(&frame)?)
    }

    /// D8 capability vector.
    pub fn capabilities(&mut self) -> Result<Capabilities, TransportError> {
        let frame = self.exchange(&Request::Capabilities)?;
        Ok(protocol::decode_capabilities(&frame)?)
    }

    /// C3 internal audio-state code.
    pub fn audio_state(&mut self) -> Result<AudioState, TransportError> {
        let frame = self.exchange(&Request::AudioState)?;
        Ok(protocol::decode_audio_state(&frame)?)
    }

    /// 05 prompt-volume level.
    pub fn prompt_volume(&mut self) -> Result<PromptVolume, TransportError> {
        let frame = self.exchange(&Request::PromptVolume)?;
        Ok(protocol::decode_prompt_volume(&frame)?)
    }

    /// 08 scene mode.
    pub fn scene_mode(&mut self) -> Result<SceneMode, TransportError> {
        let frame = self.exchange(&Request::SceneMode)?;
        Ok(protocol::decode_scene_mode(&frame)?)
    }

    /// D5 onboard EQ selection.
    pub fn eq_preset(&mut self) -> Result<EqPreset, TransportError> {
        let frame = self.exchange(&Request::EqPreset)?;
        Ok(protocol::decode_eq_preset(&frame)?)
    }

    /// 43 four-band custom EQ.
    pub fn custom_eq(&mut self) -> Result<CustomEqSettings, TransportError> {
        let frame = self.exchange(&Request::CustomEq)?;
        Ok(protocol::decode_custom_eq(&frame)?)
    }

    /// D3 shutdown timer.
    pub fn shutdown_timer(&mut self) -> Result<ShutdownTimer, TransportError> {
        let frame = self.exchange(&Request::ShutdownTimer)?;
        Ok(protocol::decode_shutdown_timer(&frame)?)
    }

    /// F0 action bound to one gesture.
    pub fn gesture_mapping(&mut self, gesture: Gesture) -> Result<GestureMapping, TransportError> {
        let frame = self.exchange(&Request::Gesture(gesture))?;
        Ok(protocol::decode_gesture_mapping(&frame)?)
    }

    /// 61 input selection.
    ///
    /// The traced firmware answers with the constant Bluetooth-facing selector,
    /// so this is not global mode telemetry. Use the dongle link state for
    /// 2.4 GHz operation.
    pub fn input_source(&mut self) -> Result<InputSource, TransportError> {
        let frame = self.exchange(&Request::InputSource)?;
        Ok(protocol::decode_input_source(&frame)?)
    }

    // -- verified setters ---------------------------------------------------

    /// 06 then 05: prompt volume with readback.
    pub fn set_prompt_volume(
        &mut self,
        volume: PromptVolume,
    ) -> Result<Readback<PromptVolume>, TransportError> {
        let _ = self.exchange_optional(&Request::SetPromptVolume(volume))?;
        let observed = self.prompt_volume()?;
        Ok(Readback::new(volume, observed))
    }

    /// CA then C9: rename with readback.
    pub fn rename(&mut self, name: &str) -> Result<Readback<String>, TransportError> {
        let _ = self.exchange_optional(&Request::Rename(name.to_string()))?;
        let observed = self.device_name()?;
        Ok(Readback::new(name.to_string(), observed))
    }

    /// 09 then 08: scene mode with readback.
    pub fn set_scene_mode(
        &mut self,
        mode: SceneMode,
    ) -> Result<Readback<SceneMode>, TransportError> {
        let _ = self.exchange_optional(&Request::SetSceneMode(mode))?;
        let observed = self.scene_mode()?;
        Ok(Readback::new(mode, observed))
    }

    /// C4 then D5: EQ selection with readback.
    pub fn set_eq_preset(
        &mut self,
        preset: EqPreset,
    ) -> Result<Readback<EqPreset>, TransportError> {
        let _ = self.exchange_optional(&Request::SetEqPreset(preset))?;
        let observed = self.eq_preset()?;
        Ok(Readback::new(preset, observed))
    }

    /// D1 then D3: shutdown timer with readback.
    pub fn set_shutdown_timer(
        &mut self,
        timer: ShutdownTimer,
    ) -> Result<Readback<ShutdownTimer>, TransportError> {
        let _ = self.exchange_optional(&Request::SetShutdownTimer(timer))?;
        let observed = self.shutdown_timer()?;
        Ok(Readback::new(timer, observed))
    }

    /// D2 then D3: cancel the shutdown timer.
    pub fn cancel_shutdown_timer(&mut self) -> Result<Readback<ShutdownTimer>, TransportError> {
        let _ = self.exchange_optional(&Request::CancelShutdownTimer)?;
        let observed = self.shutdown_timer()?;
        Ok(Readback::new(ShutdownTimer::OFF, observed))
    }

    /// F1 then F0: gesture mapping with readback.
    pub fn set_gesture_mapping(
        &mut self,
        mapping: GestureMapping,
    ) -> Result<Readback<GestureMapping>, TransportError> {
        let _ = self.exchange_optional(&Request::SetGesture(mapping))?;
        let observed = self.gesture_mapping(mapping.gesture)?;
        Ok(Readback::new(mapping, observed))
    }

    /// 46 then 43: replace all four bands and read them back.
    pub fn set_custom_eq(
        &mut self,
        settings: &CustomEqSettings,
    ) -> Result<CustomEqApply, TransportError> {
        let _ = self.exchange_optional(&Request::SetCustomEq(Box::new(settings.clone())))?;
        let observed = self.custom_eq()?;
        Ok(CustomEqApply {
            requested: settings.clone(),
            observed,
        })
    }

    /// 44 on one band, then 43.
    ///
    /// The request is derived from the current readback, because a single-band
    /// write leaves the other bands untouched.
    pub fn set_custom_eq_band(
        &mut self,
        band: CustomEqBand,
        gain: EqGain,
    ) -> Result<CustomEqApply, TransportError> {
        let baseline = self.custom_eq()?;
        let requested = baseline.with_band_gain(band, gain);
        let _ = self.exchange_optional(&Request::SetCustomEqBand { band, gain })?;
        let observed = self.custom_eq()?;
        Ok(CustomEqApply {
            requested,
            observed,
        })
    }

    /// 45: restore the default records.
    ///
    /// The reply carries the 24 default bytes; when it is missing the getter is
    /// queried instead.
    pub fn reset_custom_eq(&mut self) -> Result<CustomEqSettings, TransportError> {
        match self.exchange_optional(&Request::ResetCustomEq)? {
            Some(frame) => Ok(protocol::decode_custom_eq_bulk(&frame)?),
            None => self.custom_eq(),
        }
    }

    /// 47: write or clear the preset suffix.
    ///
    /// The getter omits a suffix that is absent, so clearing means writing four
    /// ID bytes and an empty name. Follow up with [Self::custom_eq] when the
    /// suffix has to be verified.
    pub fn set_custom_eq_suffix(
        &mut self,
        preset_id: [u8; 4],
        name: &str,
    ) -> Result<Option<Ack>, TransportError> {
        let reply = self.exchange_optional(&Request::SetCustomEqSuffix {
            preset_id,
            name: name.to_string(),
        })?;
        Ok(reply.map(|frame| protocol::decode_ack(&frame)))
    }

    /// 62: select an input source.
    ///
    /// The 2.4 GHz selection posts a deferred mode-toggle event, so it is not
    /// an idempotent assignment and the acknowledgement precedes completion.
    /// The 61 readback is not evidence of the resulting mode.
    pub fn set_input_source(&mut self, source: InputSource) -> Result<Option<Ack>, TransportError> {
        let reply = self.exchange_optional(&Request::SetInputSource(source))?;
        Ok(reply.map(|frame| protocol::decode_ack(&frame)))
    }

    // -- disruptive commands ------------------------------------------------

    /// BD: start headset-side dongle binding.
    ///
    /// Contact is lost without a reply; do not wait for one.
    pub fn bind_dongle(&mut self) -> Result<(), TransportError> {
        self.send(&Request::BindDongle)
    }

    /// CD: drop the current Bluetooth link.
    pub fn disconnect(&mut self) -> Result<(), TransportError> {
        self.send(&Request::Disconnect)
    }

    /// CF: re-pair branch, which drops the link like CD.
    pub fn repair(&mut self) -> Result<(), TransportError> {
        self.send(&Request::Repair)
    }

    /// 07: reset the device.
    ///
    /// The specification does not establish bond erasure, factory defaults or
    /// power-off for this command.
    pub fn factory_reset(&mut self) -> Result<(), TransportError> {
        self.send(&Request::FactoryReset)
    }

    /// CE: power off.
    pub fn power_off(&mut self) -> Result<(), TransportError> {
        self.send(&Request::PowerOff)
    }

    /// Read one frame for a command without sending anything.
    pub fn read_reply(
        &mut self,
        command: Command,
        timeout: Duration,
    ) -> Result<Option<Frame>, TransportError> {
        self.await_reply(command, timeout, None)
    }
}

impl<T: Transport> fmt::Debug for Client<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("unmatched", &self.unmatched.len())
            .field("buffered", &self.parser.buffered().len())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// External helpers
// ---------------------------------------------------------------------------

/// Run a helper and capture its standard output.
fn run_tool(program: &str, args: &[&str], timeout: Duration) -> Result<String, TransportError> {
    run_tool_with_input(program, args, &[], Duration::ZERO, timeout)
}

/// Run a helper, optionally feeding script lines to its standard input.
///
/// The helper is killed when it exceeds the budget. The linger duration keeps
/// the input pipe open after the script so a notification that follows a write
/// can still arrive, which is what the scripted GATT session needs.
fn run_tool_with_input(
    program: &str,
    args: &[&str],
    script: &[String],
    linger: Duration,
    timeout: Duration,
) -> Result<String, TransportError> {
    use std::io::{Read as _, Write as _};

    let mut child = ProcessCommand::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => TransportError::ToolMissing(program.to_string()),
            _ => TransportError::Io(error),
        })?;

    if let Some(stdin) = child.stdin.as_mut() {
        for line in script {
            if stdin.write_all(line.as_bytes()).is_err() {
                break;
            }
            if stdin.write_all(b"\n").is_err() {
                break;
            }
        }
        let _ = stdin.flush();
    }
    if !script.is_empty() && !linger.is_zero() {
        thread::sleep(linger);
    }
    drop(child.stdin.take());

    let stdout = child.stdout.take();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut text = Vec::new();
        if let Some(mut stdout) = stdout {
            let _ = stdout.read_to_end(&mut text);
        }
        let _ = sender.send(text);
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(error) => return Err(TransportError::Io(error)),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TransportError::External {
                tool: program.to_string(),
                detail: format!("timed out after {} ms", timeout.as_millis()),
            });
        }
        thread::sleep(POLL_INTERVAL);
    }

    receiver
        .recv_timeout(Duration::from_millis(500))
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|_| TransportError::External {
            tool: program.to_string(),
            detail: "output reader did not finish".to_string(),
        })
}

// ---------------------------------------------------------------------------
// Output parsers
// ---------------------------------------------------------------------------

/// Properties of one BlueZ `org.bluez.Device1` object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
struct BluezDevice {
    address: String,
    name: Option<String>,
    alias: Option<String>,
    paired: bool,
    connected: bool,
    uuids: Vec<String>,
    rssi: Option<i16>,
}

impl BluezDevice {
    #[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
    fn peer(&self) -> Option<Peer> {
        Some(Peer {
            address: MacAddress::parse(&self.address).ok()?,
            name: self.name.clone().or_else(|| self.alias.clone()),
            paired: self.paired,
            connected: self.connected,
            vendor_channel: None,
            vendor_uuid: self.uuids.iter().any(|uuid| is_vendor_service_uuid(uuid)),
            rssi: self.rssi,
        })
    }
}

/// Peers of the BlueZ device objects, one per address, connected and paired
/// peers first, then by address.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn peers_from_bluez(devices: &[BluezDevice]) -> Vec<Peer> {
    let mut peers: Vec<Peer> = devices.iter().filter_map(BluezDevice::peer).collect();
    peers.sort_by_key(|peer| (!peer.connected, !peer.paired, peer.address));
    peers.dedup_by_key(|peer| peer.address);
    peers
}

/// bluetoothctl devices / scan lines: "Device <mac> <name>".
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn parse_bluetoothctl_devices(text: &str) -> Vec<(MacAddress, Option<String>)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let line = line
                .strip_prefix("[NEW] ")
                .or_else(|| line.strip_prefix("[CHG] "))
                .unwrap_or(line);
            let rest = line.strip_prefix("Device ")?;
            let (address, name) = match rest.split_once(' ') {
                Some((address, name)) => (address, Some(name.trim().to_string())),
                None => (rest, None),
            };
            let address = MacAddress::parse(address).ok()?;
            Some((address, name.filter(|name| !name.is_empty())))
        })
        .collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
struct PeerDetails {
    name: Option<String>,
    alias: Option<String>,
    paired: bool,
    connected: bool,
}

/// bluetoothctl info fields.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn parse_bluetoothctl_info(text: &str) -> PeerDetails {
    let mut details = PeerDetails::default();
    for line in text.lines() {
        let line = line.trim_start();
        if let Some(value) = line.strip_prefix("Name:") {
            details.name = Some(value.trim().to_string());
        } else if let Some(value) = line.strip_prefix("Alias:") {
            details.alias = Some(value.trim().to_string());
        } else if let Some(value) = line.strip_prefix("Paired:") {
            details.paired = value.trim().eq_ignore_ascii_case("yes");
        } else if let Some(value) = line.strip_prefix("Connected:") {
            details.connected = value.trim().eq_ignore_ascii_case("yes");
        }
    }
    details
}

impl PeerDetails {
    #[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
    fn display_name(&self) -> Option<String> {
        self.name.clone().or_else(|| self.alias.clone())
    }
}

/// sdptool browse output: channel of the vendor record.
///
/// Records are separated by blank lines. A record qualifies when it names
/// JL_SPP or the vendor UUID; the ordinary SPP record (channel 1) therefore
/// never matches.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn parse_sdptool_vendor_service(text: &str) -> Option<(u8, Option<String>)> {
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut current = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(line);
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    for block in blocks {
        let vendor = block.iter().any(|line| {
            let lower = line.to_ascii_lowercase();
            lower.contains(protocol::VENDOR_CLASSIC_SERVICE_UUID) || lower.contains("jl_spp")
        });
        if !vendor {
            continue;
        }
        let name = block
            .iter()
            .find_map(|line| line.trim().strip_prefix("Service Name:"))
            .map(|value| value.trim().to_string());
        let channel = block
            .iter()
            .find_map(|line| line.trim().strip_prefix("Channel:"))
            .and_then(|value| value.trim().parse::<u8>().ok())
            .or_else(|| {
                block.iter().find_map(|line| {
                    let trimmed = line.trim();
                    let start = trimmed.find("RFCOMM")?;
                    inline_channel_number(&trimmed[start..])
                })
            });
        if let Some(channel) = channel {
            return Some((channel, name));
        }
    }
    None
}

/// Channel from an inline "RFCOMM (10)" form, skipping the protocol UUID.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn inline_channel_number(tail: &str) -> Option<u8> {
    tail.split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .find(|token| !token.starts_with("0x") && !token.starts_with("0X"))
        .and_then(|token| {
            token
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .collect::<String>()
                .parse::<u8>()
                .ok()
        })
        .filter(|channel| *channel != 0)
}

/// Get-PnpDevice lines: "<friendly name>|<instance id>".
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn parse_pnp_devices(text: &str) -> Vec<Peer> {
    text.lines()
        .filter_map(|line| {
            let (name, instance) = line.split_once('|').or_else(|| line.split_once('\u{9}'))?;
            let address = mac_from_instance_id(instance)?;
            Some(Peer {
                address,
                name: Some(name.trim().to_string()).filter(|name| !name.is_empty()),
                paired: true,
                ..Peer::default()
            })
        })
        .collect()
}

/// Bluetooth address embedded in a PnP instance ID, for example
/// BTHENUM/{...}_LOCALMFG&0000/7&C824788D23D7_C00000000.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn mac_from_instance_id(instance: &str) -> Option<MacAddress> {
    let bytes = instance.as_bytes();
    for start in 0..bytes.len().saturating_sub(11) {
        let end = start + 12;
        if end >= bytes.len() || bytes[end] != b'_' {
            continue;
        }
        if start > 0 && bytes[start - 1].is_ascii_hexdigit() {
            continue;
        }
        let candidate = &instance[start..end];
        if !candidate
            .chars()
            .all(|character| character.is_ascii_hexdigit())
        {
            continue;
        }
        if let Ok(address) = MacAddress::parse(candidate) {
            return Some(address);
        }
    }
    None
}

/// Notification values from a bluetoothctl GATT session.
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn parse_bluetoothctl_notifications(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut continuation = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(index) = trimmed.find("Value:") {
            let tail = &trimmed[index + "Value:".len()..];
            let parsed = parse_hex_tokens(tail);
            continuation = parsed.is_empty();
            bytes.extend(parsed);
            continue;
        }
        if continuation {
            let parsed = parse_hex_tokens(trimmed);
            if parsed.is_empty() {
                continuation = false;
            } else {
                bytes.extend(parsed);
            }
        }
    }
    bytes
}

/// Byte tokens such as "aa ec 00" or "0xaa,0xec".
#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
fn parse_hex_tokens(text: &str) -> Vec<u8> {
    text.split(|character: char| character.is_whitespace() || character == ',')
        .filter_map(|token| {
            let token = token.trim();
            let token = token
                .strip_prefix("0x")
                .or_else(|| token.strip_prefix("0X"))
                .unwrap_or(token);
            if token.len() != 2 || !token.chars().all(|character| character.is_ascii_hexdigit()) {
                return None;
            }
            u8::from_str_radix(token, 16).ok()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Platform backends
// ---------------------------------------------------------------------------

/// BlueZ bdaddr_t stores the address least-significant octet first.
#[cfg(any(target_os = "linux", test))]
fn linux_bdaddr_bytes(peer: MacAddress) -> [u8; 6] {
    let mut bytes = peer.octets();
    bytes.reverse();
    bytes
}

/// RFCOMM stream socket shared by the Linux (`AF_BLUETOOTH`) and Windows
/// (`AF_BTH`) backends. `socket2` owns the handle, the bounded connect and the
/// timeouts; only the address layout is platform code.
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod rfcomm {
    use std::io::{self, Read, Write};
    use std::time::Duration;

    use socket2::{Domain, Protocol, SockAddr, SockAddrStorage, Type};

    use super::MacAddress;

    pub(crate) struct Socket {
        inner: socket2::Socket,
    }

    impl Socket {
        pub(crate) fn connect(
            peer: MacAddress,
            channel: u8,
            timeout: Duration,
        ) -> io::Result<Self> {
            let inner = socket2::Socket::new(
                Domain::from(platform::FAMILY),
                Type::STREAM,
                Some(Protocol::from(platform::PROTOCOL)),
            )?;
            inner.connect_timeout(&platform::address(peer, channel), timeout)?;
            let socket = Self::from_raw(inner);
            socket.set_read_timeout(timeout)?;
            socket
                .inner
                .set_write_timeout(Some(at_least_1ms(timeout)))?;
            Ok(socket)
        }

        pub(crate) fn from_raw(inner: socket2::Socket) -> Self {
            Self { inner }
        }

        pub(crate) fn set_read_timeout(&self, timeout: Duration) -> io::Result<()> {
            self.inner.set_read_timeout(Some(at_least_1ms(timeout)))
        }

        /// `Ok(0)` when the peer closed or reset the link; `WouldBlock` when
        /// the read budget expired (the [super::Transport] contract).
        pub(crate) fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match self.inner.read(buffer) {
                Err(error) if is_closed(&error) => Ok(0),
                Err(error) if error.kind() == io::ErrorKind::TimedOut => Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "RFCOMM read timed out",
                )),
                // Includes Interrupted: the client rechecks its deadline.
                other => other,
            }
        }

        pub(crate) fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.inner
                .write_all(bytes)
                .map_err(|error| match error.kind() {
                    io::ErrorKind::WouldBlock => {
                        io::Error::new(io::ErrorKind::TimedOut, "RFCOMM write timed out")
                    }
                    _ => error,
                })
        }
    }

    fn is_closed(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::NotConnected
                | io::ErrorKind::BrokenPipe
        )
    }

    /// A zero timeout disables the timeout; round a sub-millisecond remaining
    /// budget up instead of turning it into an infinite wait.
    fn at_least_1ms(timeout: Duration) -> Duration {
        timeout.max(Duration::from_millis(1))
    }

    #[cfg(target_os = "linux")]
    mod platform {
        use super::*;

        pub(super) const FAMILY: i32 = libc::AF_BLUETOOTH;
        /// RFCOMM protocol number from bluetooth/rfcomm.h.
        pub(super) const PROTOCOL: i32 = 3;

        /// `struct sockaddr_rc` from bluetooth/rfcomm.h.
        #[repr(C)]
        struct SockaddrRc {
            rc_family: libc::sa_family_t,
            rc_bdaddr: [u8; 6],
            rc_channel: u8,
        }

        pub(super) fn address(peer: MacAddress, channel: u8) -> SockAddr {
            let mut storage = SockAddrStorage::zeroed();
            // SAFETY: sockaddr_rc is a socket address type of this platform and
            // smaller than sockaddr_storage; the length passed is its exact size.
            unsafe {
                *storage.view_as::<SockaddrRc>() = SockaddrRc {
                    rc_family: libc::AF_BLUETOOTH as libc::sa_family_t,
                    rc_bdaddr: super::super::linux_bdaddr_bytes(peer),
                    rc_channel: channel,
                };
                SockAddr::new(
                    storage,
                    std::mem::size_of::<SockaddrRc>() as socket2::socklen_t,
                )
            }
        }
    }

    #[cfg(target_os = "windows")]
    mod platform {
        use super::*;
        use windows_sys::core::GUID;
        use windows_sys::Win32::Devices::Bluetooth::{AF_BTH, BTHPROTO_RFCOMM, SOCKADDR_BTH};

        pub(super) const FAMILY: i32 = AF_BTH as i32;
        pub(super) const PROTOCOL: i32 = BTHPROTO_RFCOMM as i32;

        pub(super) fn address(peer: MacAddress, channel: u8) -> SockAddr {
            // Display-order octets become the low 48 bits, most significant
            // first, which is how Winsock encodes BTH_ADDR.
            let address = peer
                .octets()
                .into_iter()
                .fold(0u64, |acc, octet| (acc << 8) | u64::from(octet));
            let mut storage = SockAddrStorage::zeroed();
            // SAFETY: SOCKADDR_BTH is a socket address type of this platform and
            // smaller than SOCKADDR_STORAGE; the length passed is its exact size.
            unsafe {
                *storage.view_as::<SOCKADDR_BTH>() = SOCKADDR_BTH {
                    addressFamily: AF_BTH,
                    btAddr: address,
                    serviceClassId: GUID {
                        data1: 0,
                        data2: 0,
                        data3: 0,
                        data4: [0; 8],
                    },
                    port: u32::from(channel),
                };
                SockAddr::new(
                    storage,
                    std::mem::size_of::<SOCKADDR_BTH>() as socket2::socklen_t,
                )
            }
        }
    }
}

/// BlueZ over the system D-Bus: device enumeration and LE discovery sessions.
#[cfg(target_os = "linux")]
mod bluez {
    use std::collections::HashMap;
    use std::thread;
    use std::time::Duration;

    use zbus::blocking::Connection;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    use super::{BluezDevice, TOOL_TIMEOUT};

    const SERVICE: &str = "org.bluez";
    const ADAPTER: &str = "org.bluez.Adapter1";
    const DEVICE: &str = "org.bluez.Device1";

    type Properties = HashMap<String, OwnedValue>;
    type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

    fn connect() -> zbus::Result<Connection> {
        zbus::blocking::connection::Builder::system()?
            .method_timeout(TOOL_TIMEOUT)
            .build()
    }

    fn managed_objects(bus: &Connection) -> zbus::Result<ManagedObjects> {
        bus.call_method(
            Some(SERVICE),
            "/",
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )?
        .body()
        .deserialize()
    }

    /// `Device1` objects, optionally only those below `adapter`.
    fn devices_of(objects: &ManagedObjects, adapter: Option<&str>) -> Vec<BluezDevice> {
        objects
            .iter()
            .filter(|(path, _)| {
                adapter.is_none_or(|adapter| {
                    path.as_str()
                        .strip_prefix(adapter)
                        .is_some_and(|rest| rest.starts_with('/'))
                })
            })
            .filter_map(|(_, interfaces)| interfaces.get(DEVICE))
            .map(device)
            .collect()
    }

    fn device(properties: &Properties) -> BluezDevice {
        let value = |key: &str| properties.get(key).map(|value| &**value);
        let text = |key: &str| match value(key) {
            Some(Value::Str(text)) => Some(text.to_string()),
            _ => None,
        };
        BluezDevice {
            address: text("Address").unwrap_or_default(),
            name: text("Name"),
            alias: text("Alias"),
            paired: matches!(value("Paired"), Some(Value::Bool(true))),
            connected: matches!(value("Connected"), Some(Value::Bool(true))),
            uuids: match value("UUIDs") {
                Some(Value::Array(uuids)) => uuids
                    .iter()
                    .filter_map(|uuid| match uuid {
                        Value::Str(uuid) => Some(uuid.to_string()),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            },
            rssi: match value("RSSI") {
                Some(Value::I16(rssi)) => Some(*rssi),
                _ => None,
            },
        }
    }

    /// Every device object BlueZ knows, in one round trip.
    pub(super) fn devices() -> zbus::Result<Vec<BluezDevice>> {
        Ok(devices_of(&managed_objects(&connect()?)?, None))
    }

    /// Run an LE discovery session on the first adapter for `scan` and
    /// return its devices. `RSSI` is present only on devices seen during the
    /// session; BlueZ clears it when discovery stops, so the objects are read
    /// before `StopDiscovery`.
    pub(super) fn scan_le(scan: Duration) -> zbus::Result<Vec<BluezDevice>> {
        let bus = connect()?;
        let objects = managed_objects(&bus)?;
        let mut adapters: Vec<&str> = objects
            .iter()
            .filter(|(_, interfaces)| interfaces.contains_key(ADAPTER))
            .map(|(path, _)| path.as_str())
            .collect();
        adapters.sort_unstable();
        let adapter = adapters
            .first()
            .copied()
            .ok_or_else(|| zbus::Error::Failure("no Bluetooth adapter".into()))?;
        let call =
            |method: &str| bus.call_method(Some(SERVICE), adapter, Some(ADAPTER), method, &());
        let filter = HashMap::from([("Transport", Value::from("le"))]);
        bus.call_method(
            Some(SERVICE),
            adapter,
            Some(ADAPTER),
            "SetDiscoveryFilter",
            &filter,
        )?;
        call("StartDiscovery")?;
        thread::sleep(scan.clamp(Duration::from_secs(1), Duration::from_secs(20)));
        let seen = managed_objects(&bus).map(|objects| devices_of(&objects, Some(adapter)));
        // The discovery session and filter belong to this connection and end
        // with it, so a failed stop needs no recovery.
        let _ = call("StopDiscovery");
        seen
    }
}

#[cfg(target_os = "linux")]
mod backend {
    use super::*;

    pub(super) use super::rfcomm::Socket;

    /// BlueZ D-Bus first; bluetoothctl only when the bus or bluetoothd is
    /// unavailable (for example a minimal container).
    pub(super) fn discover() -> Result<Vec<Peer>, TransportError> {
        match bluez::devices() {
            Ok(devices) => Ok(with_sdp_channels(peers_from_bluez(&devices))),
            Err(bus_error) => discover_with_bluetoothctl()
                .map_err(|tool_error| fallback_error(&bus_error, tool_error)),
        }
    }

    /// Resolve SDP only for paired peers whose cached UUIDs name the vendor
    /// service, so unrelated paired devices are never paged by sdptool.
    fn with_sdp_channels(peers: Vec<Peer>) -> Vec<Peer> {
        let mut budget = 4;
        peers
            .into_iter()
            .map(|peer| {
                if !(peer.paired && peer.vendor_uuid && budget > 0) {
                    return peer;
                }
                budget -= 1;
                let vendor_channel = resolve_vendor_service(peer.address)
                    .ok()
                    .filter(|service| service.resolved)
                    .map(|service| service.channel);
                Peer {
                    vendor_channel,
                    ..peer
                }
            })
            .collect()
    }

    fn fallback_error(bus_error: &zbus::Error, tool_error: TransportError) -> TransportError {
        TransportError::External {
            tool: "BlueZ D-Bus".into(),
            detail: format!("{bus_error}; bluetoothctl fallback: {tool_error}"),
        }
    }

    fn discover_with_bluetoothctl() -> Result<Vec<Peer>, TransportError> {
        let listing = run_tool("bluetoothctl", &["devices"], TOOL_TIMEOUT)?;
        let mut peers = Vec::new();
        for (index, (address, name)) in parse_bluetoothctl_devices(&listing)
            .into_iter()
            .take(8)
            .enumerate()
        {
            let details = run_tool(
                "bluetoothctl",
                &["info", &address.to_string()],
                PEER_PROBE_TIMEOUT,
            )
            .map(|text| parse_bluetoothctl_info(&text))
            .unwrap_or_default();
            let vendor_channel = if details.paired && index < 4 {
                resolve_vendor_service(address)
                    .ok()
                    .filter(|service| service.resolved)
                    .map(|service| service.channel)
            } else {
                None
            };
            peers.push(Peer {
                address,
                name: details.display_name().or(name),
                paired: details.paired,
                connected: details.connected,
                vendor_channel,
                ..Peer::default()
            });
        }
        Ok(peers)
    }

    pub(super) fn discover_ble(scan: Duration) -> Result<Vec<Peer>, TransportError> {
        match bluez::scan_le(scan) {
            Ok(devices) => Ok(peers_from_bluez(&devices)
                .into_iter()
                .filter(|peer| peer.rssi.is_some())
                .collect()),
            Err(bus_error) => discover_ble_with_bluetoothctl(scan)
                .map_err(|tool_error| fallback_error(&bus_error, tool_error)),
        }
    }

    fn discover_ble_with_bluetoothctl(scan: Duration) -> Result<Vec<Peer>, TransportError> {
        let seconds = scan.as_secs().clamp(1, 20).to_string();
        let text = run_tool(
            "bluetoothctl",
            &["--timeout", &seconds, "scan", "le"],
            scan + TOOL_TIMEOUT,
        )?;
        let mut peers: Vec<Peer> = Vec::new();
        for (address, name) in parse_bluetoothctl_devices(&text) {
            if peers.iter().any(|peer| peer.address == address) {
                continue;
            }
            peers.push(Peer {
                address,
                name,
                ..Peer::default()
            });
        }
        Ok(peers)
    }

    pub(super) fn resolve_service(peer: MacAddress) -> Result<VendorService, TransportError> {
        match run_tool("sdptool", &["browse", &peer.to_string()], TOOL_TIMEOUT) {
            Ok(text) => match parse_sdptool_vendor_service(&text) {
                Some((channel, name)) => Ok(VendorService {
                    channel,
                    name,
                    resolved: true,
                }),
                None => Ok(VendorService {
                    channel: DEFAULT_RFCOMM_CHANNEL,
                    name: None,
                    resolved: false,
                }),
            },
            Err(TransportError::ToolMissing(_)) => Ok(VendorService {
                channel: DEFAULT_RFCOMM_CHANNEL,
                name: None,
                resolved: false,
            }),
            Err(error) => Err(error),
        }
    }

    #[cfg(test)]
    mod socket_tests {
        use super::*;
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;

        fn socket(stream: UnixStream) -> Socket {
            Socket::from_raw(socket2::Socket::from(OwnedFd::from(stream)))
        }

        #[test]
        fn receive_budget_overrides_long_connect_timeout() {
            let (stream, _peer) = UnixStream::pair().unwrap();
            let socket = socket(stream);
            socket.set_read_timeout(Duration::from_secs(6)).unwrap();
            let mut channel = RfcommChannel {
                socket,
                peer: MacAddress::from_octets([0; 6]),
                channel: 1,
            };
            let start = Instant::now();
            let error = channel
                .recv_timeout(&mut [0; 64], Duration::from_millis(20))
                .unwrap_err();
            assert!(matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ));
            assert!(start.elapsed() < Duration::from_secs(1));
        }

        #[test]
        fn socket_eof_becomes_client_disconnected() {
            let (stream, peer) = UnixStream::pair().unwrap();
            let channel = RfcommChannel {
                socket: socket(stream),
                peer: MacAddress::from_octets([0; 6]),
                channel: 1,
            };
            drop(peer);
            let mut client = Client::new(channel);
            assert!(matches!(
                client.read_reply(Command::GESTURE, Duration::from_millis(20)),
                Err(TransportError::Disconnected)
            ));
        }
    }
}

#[cfg(target_os = "windows")]
mod backend {
    use super::*;

    pub(super) use super::rfcomm::Socket;

    pub(super) fn discover() -> Result<Vec<Peer>, TransportError> {
        // The instance ID of a known Bluetooth device carries its address, for
        // example BTHENUM/{...}_LOCALMFG&0000/7&C824788D23D7_C00000000. A
        // vertical bar separates the two fields and needs no PowerShell escape.
        const SCRIPT: &str = r#"Get-PnpDevice -Class Bluetooth -Status OK | ForEach-Object { "$($_.FriendlyName)|$($_.InstanceId)" }"#;
        let text = run_tool(
            "powershell.exe",
            &["-NoProfile", "-NonInteractive", "-Command", SCRIPT],
            TOOL_TIMEOUT,
        )?;
        Ok(parse_pnp_devices(&text))
    }

    pub(super) fn discover_ble(_scan: Duration) -> Result<Vec<Peer>, TransportError> {
        Err(TransportError::NotSupported(
            "BLE discovery without a GATT helper",
        ))
    }

    pub(super) fn resolve_service(_peer: MacAddress) -> Result<VendorService, TransportError> {
        Ok(VendorService {
            channel: DEFAULT_RFCOMM_CHANNEL,
            name: None,
            resolved: false,
        })
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod backend {
    use super::*;

    pub(super) struct Socket;

    impl Socket {
        pub(super) fn connect(
            _peer: MacAddress,
            _channel: u8,
            _timeout: Duration,
        ) -> io::Result<Self> {
            Err(unsupported())
        }

        pub(super) fn set_read_timeout(&self, _timeout: Duration) -> io::Result<()> {
            Err(unsupported())
        }

        pub(super) fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Err(unsupported())
        }

        pub(super) fn write_all(&mut self, _bytes: &[u8]) -> io::Result<()> {
            Err(unsupported())
        }
    }

    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "RFCOMM is implemented for Linux and Windows",
        )
    }

    pub(super) fn discover() -> Result<Vec<Peer>, TransportError> {
        Err(TransportError::NotSupported("device discovery"))
    }

    pub(super) fn discover_ble(_scan: Duration) -> Result<Vec<Peer>, TransportError> {
        Err(TransportError::NotSupported("BLE discovery"))
    }

    pub(super) fn resolve_service(_peer: MacAddress) -> Result<VendorService, TransportError> {
        Err(TransportError::NotSupported("SDP lookup"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_bdaddr_is_reverse_display_order() {
        let peer = MacAddress::from_octets([0xC8, 0x24, 0x78, 0x8D, 0x23, 0xD7]);
        assert_eq!(
            linux_bdaddr_bytes(peer),
            [0xD7, 0x23, 0x8D, 0x78, 0x24, 0xC8]
        );
        assert_eq!(peer.octets(), [0xC8, 0x24, 0x78, 0x8D, 0x23, 0xD7]);
    }

    fn gesture_reply(selector: u8, action: u8) -> Vec<u8> {
        Frame::new(
            protocol::REPLY_HEADER,
            Command::GESTURE,
            vec![selector, action],
        )
        .unwrap()
        .encode()
        .unwrap()
    }

    #[test]
    fn delayed_gesture_reply_cannot_answer_another_selector() {
        let mock = MockTransport::new()
            .with_reply(gesture_reply(0x0A, 0x03))
            .with_reply(gesture_reply(0x05, 0x01));
        let mut client = Client::new(mock).with_timeout(short());
        let frame = client
            .exchange(&Request::Gesture(Gesture::DoublePress))
            .unwrap();
        assert_eq!(frame.payload(), &[0x05, 0x01]);
        assert_eq!(client.unmatched().len(), 1);
        assert_eq!(client.unmatched()[0].payload(), &[0x0A, 0x03]);
    }

    #[test]
    fn buffered_replies_are_quarantined_before_a_new_request() {
        let mut first_chunk = gesture_reply(0x0A, 0x03);
        first_chunk.extend(gesture_reply(0x05, 0x03));
        let mock = MockTransport::new()
            .with_reply(first_chunk)
            .with_reply(gesture_reply(0x05, 0x01));
        let mut client = Client::new(mock).with_timeout(short());
        client
            .exchange(&Request::Gesture(Gesture::SinglePress))
            .unwrap();
        let frame = client
            .exchange(&Request::Gesture(Gesture::DoublePress))
            .unwrap();
        assert_eq!(frame.payload(), &[0x05, 0x01]);
        assert_eq!(client.unmatched()[0].payload(), &[0x05, 0x03]);
    }

    #[test]
    fn buffered_unmatched_queue_is_bounded_and_in_order() {
        let mut client = Client::new(MockTransport::new());
        for value in 0..MAX_UNMATCHED + 10 {
            let frame = Frame::new(
                protocol::REPLY_HEADER,
                Command::BATTERY_LEVEL,
                vec![value as u8],
            )
            .unwrap();
            client.parser.push(&frame.encode().unwrap());
        }
        client.send(&Request::PowerOff).unwrap();
        assert_eq!(client.unmatched().len(), MAX_UNMATCHED);
        assert_eq!(client.unmatched()[0].payload(), &[10]);
        assert_eq!(client.take_unmatched().len(), MAX_UNMATCHED);
        assert!(client.unmatched().is_empty());
    }

    #[test]
    fn client_supplies_remaining_budget_to_transport() {
        struct BudgetTransport;
        impl Transport for BudgetTransport {
            fn send(&mut self, _: &[u8]) -> io::Result<()> {
                Ok(())
            }
            fn recv(&mut self, _: &mut [u8]) -> io::Result<usize> {
                panic!("unbounded receive must not be called")
            }
            fn recv_timeout(&mut self, _: &mut [u8], budget: Duration) -> io::Result<usize> {
                assert!(budget <= Duration::from_millis(20));
                thread::sleep(budget);
                Err(io::ErrorKind::TimedOut.into())
            }
        }
        let mut client = Client::new(BudgetTransport).with_timeout(Duration::from_millis(20));
        assert!(matches!(
            client.firmware_version(),
            Err(TransportError::Timeout { .. })
        ));
    }

    const VERSION_REQUEST: &str = "aaecc600005c";
    const VERSION_REPLY: &str = "bbecc6000301010476";
    const BATTERY_REPLY: &str = "bbecd0000164dc";
    const PROMPT_REPLY: &str = "bbec05000107b4";
    const PROMPT_SET_REPLY: &str = "bbec06000106b4";
    const INPUT_SET_REQUEST: &str = "aaec620002140210";
    const INPUT_SET_REPLY: &str = "bbec620001010b";
    const POWER_OFF_REQUEST: &str = "aaecce000064";
    const CUSTOM_EQ_REQUEST: &str = "aaec430000d9";
    const CUSTOM_EQ_REPLY: &str =
        "bbec43001a0604000200640607010201f40607020207d0060703021f400607df";
    const CUSTOM_EQ_CHANGED_REPLY: &str =
        "bbec43001a0604000200640507010201f40607020207d0060703021f400607de";
    const SINGLE_BAND_REQUEST: &str = "aaec44000600000064050750";
    const SINGLE_BAND_ACK: &str = "bbec44000101ed";
    const CUSTOM_RESET_REQUEST: &str = "aaec450000db";
    const CUSTOM_RESET_REPLY: &str = "bbec450018000200640607010201f40607020207d0060703021f400607d5";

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

    fn short() -> Duration {
        Duration::from_millis(40)
    }

    #[test]
    fn query_decodes_reply_and_writes_captured_request() {
        let mock = MockTransport::new().with_reply(hex(VERSION_REPLY));
        let mut client = Client::new(mock).with_timeout(short());
        assert_eq!(
            client.firmware_version().expect("version"),
            FirmwareVersion::new(1, 1, 4)
        );
        assert_eq!(client.link().written().len(), 1);
        assert_eq!(hex_of(&client.link().written()[0]), VERSION_REQUEST);
    }

    #[test]
    fn partial_chunks_are_reassembled() {
        let mock = MockTransport::new()
            .with_reply(hex("bbec05"))
            .with_reply(hex("000107"))
            .with_reply(hex("b4"));
        let mut client = Client::new(mock).with_timeout(short());
        assert_eq!(client.prompt_volume().expect("volume").level(), 7);
    }

    #[test]
    fn unmatched_replies_are_kept_for_the_caller() {
        let mock = MockTransport::new()
            .with_reply(hex(BATTERY_REPLY))
            .with_reply(hex(VERSION_REPLY));
        let mut client = Client::new(mock).with_timeout(short());
        assert_eq!(
            client.firmware_version().expect("version"),
            FirmwareVersion::new(1, 1, 4)
        );
        let unmatched = client.take_unmatched();
        assert_eq!(unmatched.len(), 1);
        assert_eq!(unmatched[0].command(), Command::BATTERY_LEVEL);
        assert!(client.take_unmatched().is_empty());
    }

    #[test]
    fn setter_readback_confirms_prompt_volume() {
        let mock = MockTransport::new()
            .with_reply(hex(PROMPT_SET_REPLY))
            .with_reply(hex(PROMPT_REPLY));
        let mut client = Client::new(mock).with_timeout(short());
        let volume = PromptVolume::new(7).expect("level");
        let readback = client.set_prompt_volume(volume).expect("set");
        assert!(readback.confirmed());
        assert_eq!(*readback.observed(), volume);
        let writes = client.link().written();
        assert_eq!(writes.len(), 2);
        assert_eq!(hex_of(&writes[0]), "aaec06000107a4");
        assert_eq!(hex_of(&writes[1]), "aaec0500009b");
    }

    #[test]
    fn optional_reply_timeout_is_not_an_error() {
        let mut client = Client::new(MockTransport::new()).with_timeout(short());
        let reply = client
            .exchange_optional(&Request::SetPromptVolume(
                PromptVolume::new(3).expect("level"),
            ))
            .expect("silent setter");
        assert!(reply.is_none());
    }

    #[test]
    fn missing_required_reply_is_a_timeout() {
        let mut client = Client::new(MockTransport::new()).with_timeout(short());
        match client.firmware_version() {
            Err(TransportError::Timeout { command }) => {
                assert_eq!(command, Command::FIRMWARE_VERSION)
            }
            other => panic!("expected a timeout, got {other:?}"),
        }
    }

    #[test]
    fn closed_link_is_reported() {
        let mut client = Client::new(MockTransport::new().with_close()).with_timeout(short());
        assert!(matches!(
            client.firmware_version(),
            Err(TransportError::Disconnected)
        ));
    }

    #[test]
    fn corrupt_reply_is_a_protocol_error() {
        let mock = MockTransport::new().with_reply(hex("bbecc6000301010477"));
        let mut client = Client::new(mock).with_timeout(short());
        match client.firmware_version() {
            Err(TransportError::Protocol(ProtocolError::ChecksumMismatch {
                declared,
                computed,
            })) => {
                assert_eq!(declared, 0x77);
                assert_eq!(computed, 0x76);
            }
            other => panic!("expected a checksum error, got {other:?}"),
        }
    }

    #[test]
    fn disruptive_command_does_not_wait_for_a_reply() {
        let mut client = Client::new(MockTransport::new()).with_timeout(short());
        client.power_off().expect("power off");
        assert_eq!(hex_of(&client.link().written()[0]), POWER_OFF_REQUEST);
    }

    #[test]
    fn input_source_setter_decodes_ack() {
        let mock = MockTransport::new().with_reply(hex(INPUT_SET_REPLY));
        let mut client = Client::new(mock).with_timeout(short());
        let ack = client
            .set_input_source(InputSource::Radio2G4)
            .expect("set")
            .expect("acknowledged");
        assert!(ack.is_success_marker());
        assert_eq!(hex_of(&client.link().written()[0]), INPUT_SET_REQUEST);
    }

    #[test]
    fn custom_eq_band_reads_baseline_and_verifies() {
        let mock = MockTransport::new()
            .with_reply(hex(CUSTOM_EQ_REPLY))
            .with_reply(hex(SINGLE_BAND_ACK))
            .with_reply(hex(CUSTOM_EQ_CHANGED_REPLY));
        let mut client = Client::new(mock).with_timeout(short());
        let gain = EqGain::from_db(-1).expect("gain");
        let apply = client
            .set_custom_eq_band(CustomEqBand::Hz100, gain)
            .expect("band");
        assert!(apply.bands_confirmed());
        assert_eq!(apply.observed().records[0].gain, gain);
        let writes = client.link().written();
        assert_eq!(writes.len(), 3);
        assert_eq!(hex_of(&writes[0]), CUSTOM_EQ_REQUEST);
        assert_eq!(hex_of(&writes[1]), SINGLE_BAND_REQUEST);
        assert_eq!(hex_of(&writes[2]), CUSTOM_EQ_REQUEST);
    }

    #[test]
    fn reset_custom_eq_decodes_bulk_records() {
        let mock = MockTransport::new().with_reply(hex(CUSTOM_RESET_REPLY));
        let mut client = Client::new(mock).with_timeout(short());
        let settings = client.reset_custom_eq().expect("reset");
        assert_eq!(settings, CustomEqSettings::baseline());
        assert_eq!(hex_of(&client.link().written()[0]), CUSTOM_RESET_REQUEST);
    }

    #[test]
    fn parses_bluetoothctl_devices_and_info() {
        let listing = r#"Device C8:24:78:8D:23:D7 HECATE G3无线版
Device C8:24:78:EA:8D:E2 EDIFIER BLE
[NEW] Device C8:24:78:EA:8D:E2 EDIFIER BLE
"#;
        let devices = parse_bluetoothctl_devices(listing);
        assert_eq!(devices.len(), 3);
        assert_eq!(devices[0].0.to_string(), "C8:24:78:8D:23:D7");
        assert_eq!(devices[0].1.as_deref(), Some("HECATE G3无线版"));
        assert_eq!(devices[1].0.to_string(), "C8:24:78:EA:8D:E2");

        let info = r#"Device C8:24:78:8D:23:D7 (public)
        Name: HECATE G3无线版
        Alias: HECATE G3
        Paired: yes
        Connected: no
"#;
        let details = parse_bluetoothctl_info(info);
        assert_eq!(details.display_name().as_deref(), Some("HECATE G3无线版"));
        assert!(details.paired);
        assert!(!details.connected);
    }

    #[test]
    fn parses_sdptool_vendor_record_not_the_generic_spp_one() {
        let text = r#"Browsing C8:24:78:8D:23:D7 ...

Service Name: Serial Port
Service RecHandle: 0x10000
Protocol Descriptor List:
  "RFCOMM" (0x0003)
    Channel: 1

Service Name: JL_SPP
Service RecHandle: 0x10011
Service Class ID List:
  UUID 128: edf00000-edfe-dfed-fedf-edfedfedfedf
Protocol Descriptor List:
  "RFCOMM" (0x0003)
    Channel: 10
"#;
        assert_eq!(
            parse_sdptool_vendor_service(text),
            Some((10, Some("JL_SPP".to_string())))
        );
        assert_eq!(parse_sdptool_vendor_service("no records here"), None);
    }

    #[test]
    fn parses_pnp_instance_ids_into_addresses() {
        let text = r#"HECATE G3无线版|BTHENUM/{00001101-0000-1000-8000-00805F9B34FB}_LOCALMFG&0000/7&C824788D23D7_C00000000
Bluetooth Radio|USB/VID_8087&PID_0026/5&1A2B3C4D&0&10
"#;
        let peers = parse_pnp_devices(text);
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].address.to_string(), "C8:24:78:8D:23:D7");
        assert!(peers[0].paired);
        assert_eq!(
            mac_from_instance_id("x/7&C824788D23D7_00000000").map(|mac| mac.to_string()),
            Some("C8:24:78:8D:23:D7".to_string())
        );
        assert_eq!(mac_from_instance_id("no address"), None);
    }

    #[test]
    fn parses_bluetoothctl_notification_values() {
        let inline =
            "[CHG] Attribute /org/bluez/hci0/dev/value Value: bb ec c6 00 03 01 01 04 76\n";
        assert_eq!(
            hex_of(&parse_bluetoothctl_notifications(inline)),
            VERSION_REPLY
        );

        let continued = r#"[CHG] Attribute /org/bluez/hci0/dev/value Value:
  bb ec c6 00 03 01 01 04 76
[bluetooth]#
"#;
        assert_eq!(
            hex_of(&parse_bluetoothctl_notifications(continued)),
            VERSION_REPLY
        );
        assert!(parse_bluetoothctl_notifications("[CHG] Connected: yes\n").is_empty());
    }

    #[test]
    fn hex_tokens_reject_prose() {
        assert_eq!(parse_hex_tokens(" aa ec 00 "), vec![0xAA, 0xEC, 0x00]);
        assert_eq!(parse_hex_tokens("0xaa,0xec"), vec![0xAA, 0xEC]);
        assert!(parse_hex_tokens("Value: not bytes here").is_empty());
    }

    #[test]
    fn bluez_uuids_identify_a_renamed_headset() {
        let renamed = BluezDevice {
            address: "C8:24:78:8D:23:D7".into(),
            name: Some("My Cans".into()),
            alias: Some("Desk".into()),
            paired: true,
            connected: true,
            uuids: vec![
                "0000110b-0000-1000-8000-00805f9b34fb".into(),
                "EDF00000-EDFE-DFED-FEDF-EDFEDFEDFEDF".into(),
            ],
            rssi: Some(-52),
        };
        let peer = renamed.peer().expect("peer");
        assert_eq!(peer.name.as_deref(), Some("My Cans"));
        assert!(peer.vendor_uuid && peer.has_vendor_service());
        assert_eq!(peer.vendor_channel, None);
        assert_eq!(peer.rssi, Some(-52));

        let ble = BluezDevice {
            address: "C8:24:78:8D:23:D8".into(),
            alias: Some("EDIFIER BLE".into()),
            uuids: vec![protocol::BLE_SERVICE_UUID.into()],
            ..BluezDevice::default()
        };
        let peer = ble.peer().expect("peer");
        assert_eq!(peer.name.as_deref(), Some("EDIFIER BLE"));
        assert!(peer.vendor_uuid && !peer.paired);

        let speaker = BluezDevice {
            address: "11:22:33:44:55:66".into(),
            uuids: vec!["0000110b-0000-1000-8000-00805f9b34fb".into()],
            ..BluezDevice::default()
        };
        assert!(!speaker.peer().expect("peer").has_vendor_service());
        let invalid = BluezDevice {
            address: "not-an-address".into(),
            ..BluezDevice::default()
        };
        assert!(invalid.peer().is_none());

        let peers = peers_from_bluez(&[speaker.clone(), ble, renamed, speaker, invalid]);
        let addresses: Vec<String> = peers.iter().map(|p| p.address.to_string()).collect();
        assert_eq!(
            addresses,
            [
                "C8:24:78:8D:23:D7",
                "11:22:33:44:55:66",
                "C8:24:78:8D:23:D8"
            ]
        );
    }
}
