//! Registry of every operation that needs an explicit confirmation: IDs used
//! by the views and preconditions. The dialog text is rendered from the
//! action by [`crate::i18n::confirm_prompt`].

use crate::hid;
use crate::message::PreconditionError;
use crate::state::{AppState, DeviceKind, FirmwareTarget};

/// Every operation that needs an explicit confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAction {
    /// Mode switch of the USB headset; it is visible only in USB mode, so
    /// only 2.4G and Bluetooth are offered.
    HeadsetSwitchMode(hid::ConnectionMode),
    HeadsetPairing,
    CoordinatedPairing,
    HeadsetClearBt,
    HeadsetFactoryReset,
    HeadsetEnterUboot,
    DonglePairing,
    DongleResetRecord,
    DongleEnterUboot,
    /// Mode switch of the RF-linked headset through the dongle; the headset
    /// is already in 2.4G mode, so only Bluetooth and USB are offered.
    DongleRemoteSwitchMode(hid::ConnectionMode),
    DongleRemoteClearBt,
    BtSwitchTo24g,
    BtDongleBinding,
    BtCoordinatedBinding,
    BtRepair,
    BtDisconnect,
    BtFactoryReset,
    BtPowerOff,
    StartUfwFlash,
}

impl ConfirmAction {
    pub const ALL: [Self; 21] = [
        Self::HeadsetSwitchMode(hid::ConnectionMode::Wireless24GHz),
        Self::HeadsetSwitchMode(hid::ConnectionMode::Bluetooth),
        Self::HeadsetPairing,
        Self::CoordinatedPairing,
        Self::HeadsetClearBt,
        Self::HeadsetFactoryReset,
        Self::HeadsetEnterUboot,
        Self::DonglePairing,
        Self::DongleResetRecord,
        Self::DongleEnterUboot,
        Self::DongleRemoteSwitchMode(hid::ConnectionMode::Bluetooth),
        Self::DongleRemoteSwitchMode(hid::ConnectionMode::WiredUsb),
        Self::DongleRemoteClearBt,
        Self::BtSwitchTo24g,
        Self::BtDongleBinding,
        Self::BtCoordinatedBinding,
        Self::BtRepair,
        Self::BtDisconnect,
        Self::BtFactoryReset,
        Self::BtPowerOff,
        Self::StartUfwFlash,
    ];

    pub const fn id(self) -> &'static str {
        use hid::ConnectionMode as Mode;
        match self {
            Self::HeadsetSwitchMode(Mode::Wireless24GHz) => "headset-switch-24g",
            Self::HeadsetSwitchMode(Mode::Bluetooth) => "headset-switch-bt",
            // Not offered (the USB headset is already in USB mode), so it is
            // not in `ALL` and `parse` never yields it.
            Self::HeadsetSwitchMode(Mode::WiredUsb) => "headset-switch-usb",
            Self::HeadsetPairing => "headset-24g-pairing",
            Self::CoordinatedPairing => "coordinated-pairing",
            Self::HeadsetClearBt => "headset-clear-bt",
            Self::HeadsetFactoryReset => "headset-factory-reset",
            Self::HeadsetEnterUboot => "headset-enter-uboot",
            Self::DonglePairing => "dongle-pairing",
            Self::DongleResetRecord => "dongle-reset-record",
            Self::DongleEnterUboot => "dongle-enter-uboot",
            // Not offered (the headset is already in 2.4G mode), so it is not
            // in `ALL` and `parse` never yields it.
            Self::DongleRemoteSwitchMode(Mode::Wireless24GHz) => "dongle-remote-switch-24g",
            Self::DongleRemoteSwitchMode(Mode::Bluetooth) => "dongle-remote-switch-bt",
            Self::DongleRemoteSwitchMode(Mode::WiredUsb) => "dongle-remote-switch-usb",
            Self::DongleRemoteClearBt => "dongle-remote-clear-bt",
            Self::BtSwitchTo24g => "bt-switch-24g",
            Self::BtDongleBinding => "bt-dongle-binding",
            Self::BtCoordinatedBinding => "bt-coordinated-binding",
            Self::BtRepair => "bt-reenter-pairing",
            Self::BtDisconnect => "bt-disconnect",
            Self::BtFactoryReset => "bt-factory-reset",
            Self::BtPowerOff => "bt-power-off",
            Self::StartUfwFlash => "start-ufw-flash",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }

    /// Erases data, powers the device off or leaves it in the bootloader; the
    /// dialog shows these as high risk. Mode switches and pairing are not.
    pub const fn is_destructive(self) -> bool {
        matches!(
            self,
            Self::HeadsetClearBt
                | Self::HeadsetFactoryReset
                | Self::HeadsetEnterUboot
                | Self::DongleResetRecord
                | Self::DongleEnterUboot
                | Self::DongleRemoteClearBt
                | Self::BtDisconnect
                | Self::BtFactoryReset
                | Self::BtPowerOff
                | Self::StartUfwFlash
        )
    }

    /// Devices the operation needs, checked before the dialog opens and again
    /// before execution.
    pub fn precondition(self, state: &AppState) -> Result<(), PreconditionError> {
        if let Some(active) = state.busy.exclusive {
            return Err(PreconditionError::Busy(active));
        }
        let need = |kind: DeviceKind| {
            if state.has(kind) {
                Ok(())
            } else {
                Err(PreconditionError::DeviceMissing(kind))
            }
        };
        let need_linked_headset = || {
            need(DeviceKind::UsbDongle)?;
            if state.dongle.rf_linked {
                Ok(())
            } else {
                Err(PreconditionError::HeadsetNotLinked)
            }
        };
        match self {
            Self::HeadsetSwitchMode(_)
            | Self::HeadsetPairing
            | Self::HeadsetClearBt
            | Self::HeadsetFactoryReset
            | Self::HeadsetEnterUboot => need(DeviceKind::UsbHeadset),
            Self::CoordinatedPairing => {
                need(DeviceKind::UsbHeadset).and(need(DeviceKind::UsbDongle))
            }
            Self::DonglePairing | Self::DongleResetRecord | Self::DongleEnterUboot => {
                need(DeviceKind::UsbDongle)
            }
            Self::DongleRemoteSwitchMode(_) | Self::DongleRemoteClearBt => {
                need_linked_headset()
            }
            Self::BtCoordinatedBinding => {
                need(DeviceKind::Bluetooth).and(need(DeviceKind::UsbDongle))
            }
            Self::BtSwitchTo24g
            | Self::BtDongleBinding
            | Self::BtRepair
            | Self::BtDisconnect
            | Self::BtFactoryReset
            | Self::BtPowerOff => need(DeviceKind::Bluetooth),
            Self::StartUfwFlash => {
                let source_kind = flash_source_kind(state.firmware.target);
                if state.firmware.flashing {
                    Err(PreconditionError::FlashInProgress)
                } else if state.firmware.approved().is_none() {
                    Err(PreconditionError::FirmwareNotApproved)
                } else if state.uboot_target().is_some() || state.has(source_kind) {
                    Ok(())
                } else if state.has(DeviceKind::Uboot) {
                    Err(PreconditionError::UbootAmbiguous)
                } else {
                    Err(PreconditionError::NoFlashTarget(source_kind))
                }
            }
        }
    }
}

pub const fn flash_source_role(target: FirmwareTarget) -> hid::DeviceRole {
    match target {
        FirmwareTarget::Headset => hid::DeviceRole::Headset,
        FirmwareTarget::Dongle => hid::DeviceRole::Dongle,
    }
}

pub const fn flash_source_kind(target: FirmwareTarget) -> DeviceKind {
    match target {
        FirmwareTarget::Headset => DeviceKind::UsbHeadset,
        FirmwareTarget::Dongle => DeviceKind::UsbDongle,
    }
}
