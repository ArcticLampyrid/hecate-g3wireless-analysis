//! Typed user-facing events and errors.
//!
//! The state and the controller never build display text: they record what
//! happened as one of these values, and [`crate::i18n`] renders it in the
//! selected language at the window projection or CLI boundary. Technical
//! details (OS errors, opcodes, descriptor dumps) go to stderr in English
//! and never enter these values, except where the text is itself data (a
//! path, a device name, a missing tool's name).

use std::path::PathBuf;

use crate::bluetooth as bt;
use crate::controller::ConfirmAction;
use crate::state::{DeviceKind, ExclusiveOp, FirmwareSource, SoundProfile, Tone, UfwVerdict};

/// An operation as named in progress, success and failure messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// A confirmed operation of the registry.
    Confirmed(ConfirmAction),
    RefreshHeadset,
    RefreshDongle,
    RefreshBluetooth,
    TriggerSoundPrompt(SoundProfile),
    SetOnboardEq(bool),
    SetPromptVolume,
    SetAutoOff,
    RenameDevice,
    SetSceneMode,
    SetEqPreset,
    ApplyCustomEq,
    ResetCustomEq,
    /// The Linux "fix now" recipe: quirk write, port reset, access rule.
    ApplyQuirk,
    /// The Linux persistent configuration install.
    InstallQuirkConfig,
}

/// How a HID command was delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Acknowledged, or sent to a command that has no reply.
    Sent,
    /// No reply; the device may have acted on it.
    NoReply,
    /// The write itself failed.
    WriteFailed,
}

impl Delivery {
    pub const fn tone(self) -> Tone {
        match self {
            Self::Sent => Tone::Success,
            Self::NoReply | Self::WriteFailed => Tone::Warning,
        }
    }
}

/// A discovery source that failed during a scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryError {
    Usb,
    Uboot,
    Bluetooth,
    Ble,
}

/// A telemetry or readout field that could not be read.
pub use crate::common::TelemetryField;

/// A completed operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionSuccess {
    HeadsetRefreshed,
    DongleRefreshed {
        headset_linked: bool,
    },
    BluetoothRefreshed,
    SoundPromptTriggered(SoundProfile),
    OnboardEqSet(bool),
    PromptVolumeSet(u8),
    /// `0` disables the timer.
    AutoOffSet(u16),
    DeviceRenamed(String),
    SceneModeSet(bt::SceneMode),
    EqPresetSet(bt::EqPreset),
    CustomEqApplied,
    CustomEqReset,
    /// A command that drops the Bluetooth link was sent.
    LinkDropped(Action),
    /// The UBOOT handoff produced a device and the image is approved.
    UbootReady,
    FlashCompleted,
    FirmwareValidated(FirmwareSource),
    CopiedToClipboard,
}

/// A completed operation whose outcome needs attention.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionWarning {
    /// A refresh of `device` answered, but these fields did not.
    PartialRefresh {
        device: DeviceKind,
        fields: Vec<TelemetryField>,
    },
    /// The readback shows the request did not take effect.
    NotApplied(Action),
    CustomEqPartial,
    /// The bands were written but the headset still plays another preset.
    CustomEqPresetDiffers(bt::EqPreset),
    UbootFirmwareNotReady(UfwVerdict),
    UbootHandoffFailed(UiError),
    /// Flashing was refused because the source changed since inspection.
    FirmwareSourceChanged,
    /// The clipboard refused the text (OS error text).
    CopyFailed(String),
}

/// Why an operation cannot start in the current state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreconditionError {
    /// An exclusive operation is running.
    Busy(ExclusiveOp),
    /// `requested` cannot start while `active` holds the exclusive slot.
    ExclusiveBusy {
        active: ExclusiveOp,
        requested: ExclusiveOp,
    },
    /// The privileged Linux helper runs; `requested` waits for it.
    QuirkBusy(Option<ExclusiveOp>),
    /// USB work is refused while `0` owns the bus.
    UsbPaused(ExclusiveOp),
    DeviceMissing(DeviceKind),
    HeadsetNotLinked,
    FlashInProgress,
    FirmwareNotApproved,
    UbootAmbiguous,
    /// Neither a UBOOT target nor the device of this kind is attached.
    NoFlashTarget(DeviceKind),
}

/// A window input the controller rejects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputError {
    UnknownConfirmAction(String),
    UnsupportedConnectionMode,
    UnknownSoundMode(i32),
    UnknownEqPreset(i32),
    UnsupportedAutoOff(i32),
    InvalidDeviceName { limit: usize },
    EqGainOutOfRange(i16),
    FirmwarePathMissing,
}

/// A failed backend operation, in user terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiError {
    // HID.
    DeviceNotAttached,
    DeviceAmbiguous,
    /// The vendor collection is missing (restricted enumeration).
    DeviceRestricted,
    DeviceTimeout,
    DeviceInUse,
    DeviceRejected,
    DeviceIo,
    DeviceProtocol,
    SettingRejected,
    // Bluetooth.
    HeadsetTimeout,
    LinkLost,
    BtConnectFailed,
    ToolMissing(String),
    PeerNotFound,
    Unsupported,
    BluetoothService,
    HeadsetProtocol,
    InvalidBtAddress,
    BleUnavailable,
    SessionUnavailable,
    // UBOOT and firmware.
    UbootInventory,
    /// Several new UBOOT targets appeared after a handoff.
    UbootAmbiguous(usize),
    UbootTimeout,
    /// The UBOOT storage node could not be opened (permissions).
    UbootAccess,
    FlashWrite,
    FirmwareUnset,
    FirmwareUnreadable(PathBuf),
    FirmwareModified(PathBuf),
    FirmwareUnusable,
    // Linux quirk helper.
    QuirkUnsupportedPlatform,
    ElevationUnavailable,
    AuthorizationCancelled,
    QuirkCommandFailed,
}

/// Outcome of a successful Linux "fix now" recipe, judged from the rescan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuirkApplyOutcome {
    NoDevices,
    Reconnected,
    StillRestricted,
}

/// Result of the last Linux quirk action, kept on the quirk panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuirkNotice {
    Applied(QuirkApplyOutcome),
    Installed { usbcore_builtin: bool },
    Failed { action: Action, error: UiError },
}

impl QuirkNotice {
    pub const fn tone(&self) -> Tone {
        match self {
            Self::Applied(QuirkApplyOutcome::StillRestricted) => Tone::Warning,
            Self::Applied(_) | Self::Installed { .. } => Tone::Success,
            Self::Failed { .. } => Tone::Danger,
        }
    }
}

/// The status line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum StatusMessage {
    #[default]
    Ready,
    OperationCancelled,
    ScanningDevices,
    ScanningBluetooth,
    DiscoveryComplete {
        found: Vec<(DeviceKind, usize)>,
        errors: Vec<DiscoveryError>,
    },
    InProgress(Action),
    WaitingForUboot,
    FlashRunning,
    Succeeded(ActionSuccess),
    /// A HID command left the host.
    Delivered {
        action: Action,
        delivery: Delivery,
    },
    /// Coordinated 2.4G pairing reached both ends.
    PairingStarted {
        headset: Delivery,
        dongle: Delivery,
    },
    Warning(ActionWarning),
    Failed {
        action: Action,
        error: UiError,
    },
    PreconditionFailed(PreconditionError),
    InvalidInput(InputError),
    /// The window refuses to close during this operation.
    CloseBlocked(ExclusiveOp),
    Quirk(QuirkNotice),
    NoFirmwareSelected,
    FirmwareRejected(UfwVerdict),
}

impl StatusMessage {
    pub fn tone(&self) -> Tone {
        match self {
            Self::Ready | Self::OperationCancelled | Self::NoFirmwareSelected => Tone::Neutral,
            Self::ScanningDevices
            | Self::ScanningBluetooth
            | Self::InProgress(_)
            | Self::WaitingForUboot
            | Self::FlashRunning => Tone::Info,
            Self::DiscoveryComplete { errors, .. } if errors.is_empty() => Tone::Success,
            Self::DiscoveryComplete { .. } => Tone::Warning,
            Self::Succeeded(_) => Tone::Success,
            Self::Delivered { delivery, .. } => delivery.tone(),
            Self::PairingStarted { headset, dongle } => {
                if *headset == Delivery::Sent && *dongle == Delivery::Sent {
                    Tone::Success
                } else {
                    Tone::Warning
                }
            }
            Self::Warning(_) | Self::PreconditionFailed(_) | Self::InvalidInput(_) => Tone::Warning,
            Self::Failed { .. } | Self::CloseBlocked(_) | Self::FirmwareRejected(_) => Tone::Danger,
            Self::Quirk(notice) => notice.tone(),
        }
    }
}

impl From<ActionSuccess> for StatusMessage {
    fn from(success: ActionSuccess) -> Self {
        Self::Succeeded(success)
    }
}

impl From<ActionWarning> for StatusMessage {
    fn from(warning: ActionWarning) -> Self {
        Self::Warning(warning)
    }
}

impl From<PreconditionError> for StatusMessage {
    fn from(error: PreconditionError) -> Self {
        Self::PreconditionFailed(error)
    }
}

impl From<InputError> for StatusMessage {
    fn from(error: InputError) -> Self {
        Self::InvalidInput(error)
    }
}
