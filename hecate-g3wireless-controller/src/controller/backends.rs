//! Worker threads, the backends they own and the guards that track activity
//! and exclusive hardware operations in [`AppState::busy`].

use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use super::discovery::{apply_usb_discovery, discover_usb, discovery_status, hid_selection};
use super::store::Store;
use crate::bluetooth as bt;
use crate::hid;
use crate::message::{Action, Delivery, PreconditionError, StatusMessage, UiError};
use crate::state::{
    AppState, BluetoothSessionState, BtLinkKind, BusyState, DeviceKind, DeviceLocator,
    DeviceStatus, ExclusiveOp, Sections,
};

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

type Job<B> = Box<dyn FnOnce(&mut B) + Send>;

/// Single thread executing jobs in submission order against one backend.
/// Dropping it closes the queue and joins the thread after the running job.
pub(super) struct Worker<B> {
    sender: Option<mpsc::Sender<Job<B>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl<B: Send + 'static> Worker<B> {
    pub(super) fn spawn(name: &str, mut backend: B) -> Self {
        let (sender, receiver) = mpsc::channel::<Job<B>>();
        let handle = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                for job in receiver {
                    job(&mut backend);
                }
            })
            .expect("spawn worker thread");
        Self {
            sender: Some(sender),
            handle: Some(handle),
        }
    }

    /// Queue a job. A job that cannot be queued is dropped, which releases
    /// any guard it owns.
    pub(super) fn submit(&self, job: impl FnOnce(&mut B) + Send + 'static) {
        if let Some(sender) = &self.sender {
            let _ = sender.send(Box::new(job));
        }
    }
}

impl<B> Drop for Worker<B> {
    fn drop(&mut self) {
        // Closing the channel ends the worker loop after the queued jobs.
        drop(self.sender.take());
        if let Some(handle) = self.handle.take() {
            // A worker cannot join itself; detach in that case.
            if handle.thread().id() != thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------------

/// Worker queue whose jobs [`ActivityGuard`] counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lane {
    Usb,
    Bt,
}

impl Lane {
    fn adjust(self, busy: BusyState, enter: bool) -> BusyState {
        let step = |count: u32| {
            if enter {
                count + 1
            } else {
                count.saturating_sub(1)
            }
        };
        match self {
            Self::Usb => BusyState {
                usb_jobs: step(busy.usb_jobs),
                ..busy
            },
            Self::Bt => BusyState {
                bt_jobs: step(busy.bt_jobs),
                ..busy
            },
        }
    }
}

/// Counts one queued or running job; released when the job ends or is
/// dropped unexecuted.
pub(super) struct ActivityGuard {
    store: Arc<Store>,
    lane: Lane,
}

impl ActivityGuard {
    pub(super) fn enter(store: &Arc<Store>, lane: Lane) -> Self {
        store.update(|s| s.with_busy(lane.adjust(s.busy, true)));
        Self {
            store: Arc::clone(store),
            lane,
        }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        let lane = self.lane;
        self.store
            .update(|s| s.with_busy(lane.adjust(s.busy, false)));
    }
}

/// Holds the exclusive hardware-operation slot until dropped.
pub(super) struct ExclusiveGuard {
    store: Arc<Store>,
    op: ExclusiveOp,
}

impl ExclusiveGuard {
    pub(super) fn acquire(store: &Arc<Store>, op: ExclusiveOp) -> Result<Self, PreconditionError> {
        store.try_update(|s| s.try_begin_exclusive(op))?;
        Ok(Self {
            store: Arc::clone(store),
            op,
        })
    }
}

impl Drop for ExclusiveGuard {
    fn drop(&mut self) {
        let op = self.op;
        self.store.update(|s| s.end_exclusive(op));
    }
}

/// Holds the Linux quirk helper flag until dropped.
pub(super) struct QuirkGuard {
    store: Arc<Store>,
}

impl QuirkGuard {
    pub(super) fn acquire(store: &Arc<Store>) -> Result<Self, PreconditionError> {
        store.try_update(|s| {
            if s.quirk_busy() {
                Err(PreconditionError::QuirkBusy(None))
            } else {
                Ok(s.with_busy(BusyState {
                    quirk: true,
                    ..s.busy
                }))
            }
        })?;
        Ok(Self {
            store: Arc::clone(store),
        })
    }
}

impl Drop for QuirkGuard {
    fn drop(&mut self) {
        self.store.update(|s| {
            s.with_busy(BusyState {
                quirk: false,
                ..s.busy
            })
        });
    }
}

// ---------------------------------------------------------------------------
// USB backend
// ---------------------------------------------------------------------------

/// A HID failure in user terms. The window never shows opcodes or
/// descriptor details; the technical message goes to stderr for diagnosis.
pub(super) fn hid_error(error: hid::TransportError) -> UiError {
    use hid::TransportError as E;
    eprintln!("HID: {error}");
    match error {
        E::NotAttached(_) => UiError::DeviceNotAttached,
        E::Ambiguous(_) => UiError::DeviceAmbiguous,
        E::NoUsablePath { .. } | E::ChannelNotExposed(_) | E::DescriptorUnavailable => {
            UiError::DeviceRestricted
        }
        E::Timeout { .. } => UiError::DeviceTimeout,
        E::InputNeverQuiet(_) => UiError::DeviceInUse,
        E::DeviceRejected { .. } => UiError::DeviceRejected,
        E::Hid(_) | E::Io(_) | E::ShortWrite { .. } => UiError::DeviceIo,
        E::Protocol(_) | E::OversizedRead(_) => UiError::DeviceProtocol,
    }
}

/// A Bluetooth failure in user terms; the technical message goes to stderr,
/// as for [`hid_error`].
pub(super) fn bt_error(error: &bt::TransportError) -> UiError {
    use bt::TransportError as E;
    eprintln!("Bluetooth: {error}");
    match error {
        E::Timeout { .. } => UiError::HeadsetTimeout,
        E::Disconnected => UiError::LinkLost,
        E::Io(_) => UiError::BtConnectFailed,
        E::ToolMissing(tool) => UiError::ToolMissing(tool.to_string()),
        E::NoPeer(_) => UiError::PeerNotFound,
        E::NotSupported(_) => UiError::Unsupported,
        E::External { .. } => UiError::BluetoothService,
        E::Protocol(_) => UiError::HeadsetProtocol,
    }
}

/// Owner of the HID transport, reopened whenever the pinned selection changes
/// or an operation fails.
#[derive(Default)]
pub struct UsbBackend {
    hid: Option<(hid::DeviceSelection, hid::HidTransport)>,
}

impl UsbBackend {
    pub(super) fn with_hid<T>(
        &mut self,
        selection: &hid::DeviceSelection,
        role: hid::DeviceRole,
        op: impl FnOnce(&mut hid::HidTransport) -> Result<T, UiError>,
    ) -> Result<T, UiError> {
        if !matches!(&self.hid, Some((pinned, _)) if pinned == selection) {
            self.hid = None;
            let transport = hid::HidTransport::open(selection.clone()).map_err(hid_error)?;
            self.hid = Some((selection.clone(), transport));
        }
        let result = match self.hid.as_mut() {
            Some((_, transport)) if transport.is_attached(role) => op(transport),
            _ => Err(hid_error(hid::TransportError::NotAttached(role))),
        };
        if result.is_err() {
            self.hid = None;
        }
        result
    }

    pub(super) fn reset(&mut self) {
        self.hid = None;
    }
}

/// HID endpoint of an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HidTarget {
    Headset,
    Dongle,
}

impl HidTarget {
    pub(super) const fn role(self) -> hid::DeviceRole {
        match self {
            Self::Headset => hid::DeviceRole::Headset,
            Self::Dongle => hid::DeviceRole::Dongle,
        }
    }

    pub(super) const fn kind(self) -> DeviceKind {
        match self {
            Self::Headset => DeviceKind::UsbHeadset,
            Self::Dongle => DeviceKind::UsbDongle,
        }
    }
}

/// Everything a queued HID job needs, captured on the UI thread.
#[derive(Debug, Clone)]
pub(super) struct HidRequest {
    pub(super) target: HidTarget,
    pub(super) action: Action,
    pub(super) selection: hid::DeviceSelection,
    /// Sidebar entry the reply belongs to.
    pub(super) device_id: Option<String>,
    /// Two-way properties to reconcile when the job ends.
    pub(super) sections: Sections,
}

impl HidRequest {
    pub(super) fn new(
        state: &AppState,
        target: HidTarget,
        action: Action,
        sections: Sections,
    ) -> Self {
        Self {
            target,
            action,
            selection: hid_selection(state),
            device_id: state
                .target_of(target.kind())
                .map(|device| device.id.clone()),
            sections,
        }
    }
}

/// Run one HID operation on the USB worker and fold its outcome into the
/// store. The affected sections are reconciled on success and failure.
pub(super) fn run_hid<T>(
    store: &Arc<Store>,
    backend: &mut UsbBackend,
    request: &HidRequest,
    op: impl FnOnce(&mut hid::HidTransport, hid::DeviceRole) -> Result<T, UiError>,
    on_ok: impl FnOnce(&AppState, Option<&str>, T) -> AppState,
) {
    let target = request.target;
    match backend.with_hid(&request.selection, target.role(), |hid| {
        op(hid, target.role())
    }) {
        Ok(value) => store.update(|s| on_ok(s, request.device_id.as_deref(), value)),
        Err(error) => store.update(|s| {
            s.with_status(StatusMessage::Failed {
                action: request.action,
                error,
            })
        }),
    }
    store.resync_sections(request.sections);
}

pub(super) fn require_ack(ack: hid::Ack) -> Result<(), UiError> {
    if ack.is_success() {
        Ok(())
    } else {
        eprintln!("HID: acknowledgement status {:02X}", ack.status);
        Err(UiError::SettingRejected)
    }
}

/// How a disruptive command reached the device; a failed write is logged.
pub(super) fn delivery(report: &hid::DeliveryReport) -> Delivery {
    match report {
        hid::DeliveryReport::Acknowledged { .. } | hid::DeliveryReport::Sent { .. } => {
            Delivery::Sent
        }
        hid::DeliveryReport::NoReply => Delivery::NoReply,
        hid::DeliveryReport::WriteFailed { error } => {
            eprintln!("HID: command write failed: {error}");
            Delivery::WriteFailed
        }
    }
}

pub(super) fn rediscover_usb(store: &Arc<Store>, backend: &mut UsbBackend) {
    backend.reset();
    let snapshot = discover_usb();
    store.update(|state| {
        discovery_status(
            &apply_usb_discovery(state, snapshot.devices),
            &snapshot.errors,
        )
    });
}

/// Follow-up after a disruptive HID command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum After {
    Nothing,
    Rediscover,
    AwaitUboot(crate::state::FirmwareTarget),
}

// ---------------------------------------------------------------------------
// Bluetooth backend
// ---------------------------------------------------------------------------

/// Bluetooth link of either flavour.
pub enum BtLink {
    Rfcomm(bt::RfcommChannel),
    /// Scripted GATT session; the transport implements it on Linux only.
    #[cfg(target_os = "linux")]
    Ble(bt::BleGatt),
}

impl bt::Transport for BtLink {
    fn send(&mut self, frame: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Rfcomm(link) => link.send(frame),
            #[cfg(target_os = "linux")]
            Self::Ble(link) => link.send(frame),
        }
    }

    fn recv(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Rfcomm(link) => link.recv(buf),
            #[cfg(target_os = "linux")]
            Self::Ble(link) => link.recv(buf),
        }
    }

    fn recv_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        match self {
            Self::Rfcomm(link) => link.recv_timeout(buf, timeout),
            #[cfg(target_os = "linux")]
            Self::Ble(link) => link.recv_timeout(buf, timeout),
        }
    }
}

/// The Bluetooth entry an operation addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BtTarget {
    pub(super) device_id: String,
    pub(super) address: String,
    pub(super) link: BtLinkKind,
}

pub(super) fn bt_target(state: &AppState) -> Option<BtTarget> {
    let device = state.target_of(DeviceKind::Bluetooth)?;
    match &device.locator {
        DeviceLocator::Bluetooth { address, link } => Some(BtTarget {
            device_id: device.id.clone(),
            address: address.clone(),
            link: *link,
        }),
        _ => None,
    }
}

struct BtSession {
    target: BtTarget,
    client: bt::Client<BtLink>,
}

#[derive(Default)]
pub struct BtBackend {
    session: Option<BtSession>,
}

const BT_CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

impl BtBackend {
    fn connect(target: &BtTarget) -> Result<bt::Client<BtLink>, UiError> {
        let address =
            bt::MacAddress::parse(&target.address).map_err(|_| UiError::InvalidBtAddress)?;
        let link = match target.link {
            BtLinkKind::Rfcomm => {
                let channel = bt::resolve_vendor_service(address)
                    .map(|service| service.channel)
                    .unwrap_or(bt::DEFAULT_RFCOMM_CHANNEL);
                let link = bt::open(address, channel, BT_CONNECT_TIMEOUT).map_err(|error| {
                    // The cached SDP channel may be stale; read it again next time.
                    bt::forget_vendor_service(address);
                    bt_error(&error)
                })?;
                BtLink::Rfcomm(link)
            }
            #[cfg(target_os = "linux")]
            BtLinkKind::Ble => BtLink::Ble(bt::BleGatt::new(address)),
            #[cfg(not(target_os = "linux"))]
            BtLinkKind::Ble => return Err(UiError::BleUnavailable),
        };
        Ok(bt::Client::new(link))
    }

    /// Run `op` on the session for `target`, connecting first when needed.
    /// A lost link or an unanswered request drops the session so the next
    /// operation reconnects instead of reusing a dead link.
    pub(super) fn with_client<T>(
        &mut self,
        target: &BtTarget,
        op: impl FnOnce(&mut bt::Client<BtLink>) -> Result<T, bt::TransportError>,
    ) -> Result<T, UiError> {
        if !matches!(&self.session, Some(session) if &session.target == target) {
            self.session = None;
            let client = Self::connect(target)?;
            self.session = Some(BtSession {
                target: target.clone(),
                client,
            });
        }
        let session = self.session.as_mut().ok_or(UiError::SessionUnavailable)?;
        let result = op(&mut session.client);
        if matches!(
            result,
            Err(bt::TransportError::Disconnected
                | bt::TransportError::Io(_)
                | bt::TransportError::Timeout { .. })
        ) {
            self.session = None;
        }
        result.map_err(|error| bt_error(&error))
    }

    pub(super) fn close(&mut self) {
        self.session = None;
    }
}

/// Everything a queued Bluetooth job needs, captured on the UI thread.
#[derive(Debug, Clone)]
pub(super) struct BtRequest {
    pub(super) target: BtTarget,
    pub(super) action: Action,
    pub(super) sections: Sections,
    /// The command drops the control link; close the session afterwards.
    pub(super) disruptive: bool,
}

/// Run one Bluetooth operation on the Bluetooth worker and fold its outcome
/// into the store. A failure marks the entry and the session disconnected.
pub(super) fn run_bt<T>(
    store: &Arc<Store>,
    backend: &mut BtBackend,
    request: &BtRequest,
    op: impl FnOnce(&mut bt::Client<BtLink>) -> Result<T, bt::TransportError>,
    on_ok: impl FnOnce(&AppState, &BtTarget, T) -> AppState,
) {
    let result = backend.with_client(&request.target, op);
    if request.disruptive {
        backend.close();
    }
    match result {
        Ok(value) => store.update(|s| on_ok(s, &request.target, value)),
        Err(error) => store.update(|s| {
            AppState {
                bluetooth: BluetoothSessionState {
                    connected: false,
                    ..s.bluetooth.clone()
                },
                ..s.map_device_by_id(&request.target.device_id, |d| {
                    d.with_status(DeviceStatus::NoResponse)
                })
            }
            .with_status(StatusMessage::Failed {
                action: request.action,
                error: error.clone(),
            })
        }),
    }
    store.resync_sections(request.sections);
}
