//! Connects the Slint window to the HID, Bluetooth, Jieli and Linux quirk
//! backends.
//!
//! - The UI thread owns no device handle. Blocking I/O runs on two workers:
//!   one owns the HID transport, UBOOT flashing and the Linux port reset, the
//!   other owns the Bluetooth control link. Each executes queued jobs in order
//!   and is joined when the controller is dropped.
//! - All state lives in one [`Store`]. Workers submit pure transitions
//!   (`&AppState -> AppState`); the store re-projects changed fields on the UI
//!   thread and reconciles two-way bound widgets after every operation.
//! - Operations that re-enumerate a device, program flash or drop a control
//!   link hold one exclusive slot ([`ExclusiveOp`]), so they never overlap;
//!   the window refuses to close while a transition holds it.
//! - Destructive and mode-changing operations are named by [`ConfirmAction`],
//!   the single registry of confirmation IDs and preconditions; the dialog
//!   text is projected from `AppState::confirm` by [`crate::i18n`].
//! - Outcomes are recorded as typed [`crate::message`] values; the controller
//!   builds no display text.
//!
//! Submodules: [`confirm`] (registry), [`discovery`], [`telemetry`] (pure
//! state mapping), [`firmware`], [`store`], `backends` (workers and guards),
//! `usb` / `bluetooth` / `quirk` (actions) and `desktop` (file picker and
//! clipboard).

mod backends;
mod bluetooth;
pub mod confirm;
mod desktop;
pub mod discovery;
pub mod firmware;
mod quirk;
pub mod store;
pub mod telemetry;
#[cfg(test)]
mod tests;
mod usb;

use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use slint::ComponentHandle;

use self::backends::{rediscover_usb, ActivityGuard, After, HidTarget, Lane, Worker};
pub use self::backends::{BtBackend, BtLink, UsbBackend};
pub use self::confirm::{flash_source_kind, flash_source_role, ConfirmAction};
pub use self::desktop::pick_ufw_file;
pub use self::discovery::{
    apply_usb_discovery, bluetooth_devices_from_peers, discover_all, discover_bluetooth,
    discover_usb, hid_selection, is_hecate_peer, known_bt_addresses, new_uboot_device,
    usb_devices_from_discovery, DiscoverySnapshot,
};
pub use self::firmware::{
    flash_progress_percent, inspect_and_pin, inspect_firmware, inspect_firmware_details,
    load_firmware, prepare_firmware, summarize_inspection, uboot_path, HECATE_PREPARATION,
};
pub use self::quirk::quirk_state_from_scan;
pub use self::store::Store;
pub use self::telemetry::{
    apply_bt_readout, apply_headset_telemetry, apply_dongle_telemetry, read_bt_state, BtReadout,
};
use crate::bluetooth as bt;
use crate::hid;
use crate::i18n::{self, LanguagePreference};
use crate::message::{Action, InputError, StatusMessage};
use crate::state::{AppState, DeviceKind, ExclusiveOp, FirmwareTarget, Sections};
use crate::{
    AppWindow, BluetoothBridge, FirmwareBridge, HeadsetBridge, QuirkBridge, DongleBridge,
    ShellBridge,
};

/// UI-thread handle; callbacks hold it through an `Rc`.
pub struct Controller {
    store: Arc<Store>,
    ui: slint::Weak<AppWindow>,
    usb: Worker<UsbBackend>,
    bt: Worker<BtBackend>,
    clipboard: desktop::Clipboard,
}

/// Wire every `AppWindow` callback, protect the window against closing during
/// device transitions and start the initial scans.
pub fn install(ui: &AppWindow) -> Rc<Controller> {
    let initial = AppState {
        system_locale: i18n::system_locale(),
        ..AppState::default()
    };
    let store = Arc::new(Store::new(ui.as_weak(), initial));
    store.render(ui);
    let controller = Controller::new(ui, store);
    wire(ui, &controller);
    protect_close(ui, &controller.store);
    controller.refresh_devices(None);
    controller.refresh_linux_quirk();
    controller.inspect_selected_firmware();
    controller
}

/// Keep the window open while a flash, UBOOT handoff or port reset runs.
fn protect_close(ui: &AppWindow, store: &Arc<Store>) {
    let store = Arc::clone(store);
    ui.window()
        .on_close_requested(move || match store.snapshot().close_blocker() {
            Some(op) => {
                store.update(|s| s.with_status(StatusMessage::CloseBlocked(op)));
                slint::CloseRequestResponse::KeepWindowShown
            }
            None => slint::CloseRequestResponse::HideWindow,
        });
}

/// `on!(ui, Bridge, controller, on_callback, |c, args..| body)` wires one
/// bridge-global callback to a controller method.
macro_rules! on {
    ($ui:expr, $bridge:ident, $controller:expr, $callback:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
        let $c = Rc::clone($controller);
        $ui.global::<$bridge>().$callback(move |$($arg),*| $body);
    }};
}

fn wire(ui: &AppWindow, controller: &Rc<Controller>) {
    // Navigation.
    on!(
        ui,
        ShellBridge,
        controller,
        on_select_device,
        |c, _index, id| c.select_device(&id)
    );
    on!(ui, ShellBridge, controller, on_refresh_devices, |c| c
        .refresh_devices(None));
    on!(ui, ShellBridge, controller, on_scan_bluetooth, |c| c
        .refresh_devices(Some(Duration::from_secs(5))));
    on!(
        ui,
        ShellBridge,
        controller,
        on_toggle_linux_quirk_view,
        |c| c.refresh_linux_quirk()
    );
    on!(
        ui,
        ShellBridge,
        controller,
        on_request_confirm_action,
        |c, id| c.request_confirm(&id)
    );
    on!(
        ui,
        ShellBridge,
        controller,
        on_confirm_action_accepted,
        |c, id| c.confirm_accepted(&id)
    );
    on!(
        ui,
        ShellBridge,
        controller,
        on_confirm_action_cancelled,
        |c| c.store.update(|s| s
            .with_confirm(None)
            .with_status(StatusMessage::OperationCancelled))
    );
    on!(
        ui,
        ShellBridge,
        controller,
        on_select_language,
        |c, index| c.select_language(index)
    );

    // USB headset.
    on!(ui, HeadsetBridge, controller, on_refresh_status, |c| c
        .refresh_headset());
    on!(
        ui,
        HeadsetBridge,
        controller,
        on_select_sound_mode,
        |c, value| c.set_sound_profile(HidTarget::Headset, value)
    );
    on!(
        ui,
        HeadsetBridge,
        controller,
        on_set_onboard_dsp,
        |c, on| c.set_onboard_sound(HidTarget::Headset, on)
    );
    on!(
        ui,
        HeadsetBridge,
        controller,
        on_apply_prompt_volume,
        |c, value| c.set_hid_prompt_volume(HidTarget::Headset, value)
    );
    on!(
        ui,
        HeadsetBridge,
        controller,
        on_select_auto_off_minutes,
        |c, value| c.set_auto_off(HidTarget::Headset, value)
    );
    on!(
        ui,
        HeadsetBridge,
        controller,
        on_switch_connection_mode,
        |c, mode| {
            // The USB headset is visible only in USB mode, so USB is not offered.
            match u8::try_from(mode)
                .ok()
                .and_then(hid::ConnectionMode::from_value)
            {
                Some(mode) if mode != hid::ConnectionMode::WiredUsb => {
                    c.open_confirm(ConfirmAction::HeadsetSwitchMode(mode))
                }
                _ => c.report(InputError::UnsupportedConnectionMode),
            }
        }
    );
    on!(ui, HeadsetBridge, controller, on_start_24g_pairing, |c| c
        .open_confirm(ConfirmAction::HeadsetPairing));
    on!(
        ui,
        ShellBridge,
        controller,
        on_start_coordinated_pairing,
        |c| c.open_confirm(ConfirmAction::CoordinatedPairing)
    );

    // USB dongle.
    on!(ui, DongleBridge, controller, on_refresh_status, |c| c
        .refresh_dongle());
    on!(ui, DongleBridge, controller, on_start_pairing, |c| c
        .open_confirm(ConfirmAction::DonglePairing));
    on!(
        ui,
        DongleBridge,
        controller,
        on_select_remote_sound_mode,
        |c, value| c.set_sound_profile(HidTarget::Dongle, value)
    );
    on!(
        ui,
        DongleBridge,
        controller,
        on_set_remote_onboard_dsp,
        |c, on| c.set_onboard_sound(HidTarget::Dongle, on)
    );
    on!(
        ui,
        DongleBridge,
        controller,
        on_apply_remote_prompt_volume,
        |c, value| c.set_hid_prompt_volume(HidTarget::Dongle, value)
    );
    on!(
        ui,
        DongleBridge,
        controller,
        on_select_remote_auto_off,
        |c, value| c.set_auto_off(HidTarget::Dongle, value)
    );
    on!(
        ui,
        DongleBridge,
        controller,
        on_remote_switch_connection_mode,
        |c, mode| {
            match u8::try_from(mode)
                .ok()
                .and_then(hid::ConnectionMode::from_value)
            {
                Some(mode) if mode != hid::ConnectionMode::Wireless24GHz => {
                    c.open_confirm(ConfirmAction::DongleRemoteSwitchMode(mode))
                }
                _ => c.report(InputError::UnsupportedConnectionMode),
            }
        }
    );

    // Bluetooth.
    on!(ui, BluetoothBridge, controller, on_refresh_state, |c| c
        .refresh_bluetooth());
    on!(
        ui,
        BluetoothBridge,
        controller,
        on_rename_device,
        |c, name| c.rename_bluetooth(name.to_string())
    );
    on!(
        ui,
        BluetoothBridge,
        controller,
        on_select_scene,
        |c, value| c.set_bt_scene(value)
    );
    on!(
        ui,
        BluetoothBridge,
        controller,
        on_select_eq_preset,
        |c, value| c.set_bt_eq_preset(value)
    );
    on!(
        ui,
        BluetoothBridge,
        controller,
        on_update_eq_band,
        |c, index, gain, q| {
            c.edit_eq_band(index, gain, q);
            c.apply_custom_eq();
        }
    );
    on!(ui, BluetoothBridge, controller, on_reset_custom_eq, |c| c
        .reset_custom_eq());
    on!(
        ui,
        BluetoothBridge,
        controller,
        on_apply_prompt_volume,
        |c, value| c.set_bt_prompt_volume(value)
    );
    on!(
        ui,
        BluetoothBridge,
        controller,
        on_select_shutdown_timer,
        |c, value| c.set_bt_shutdown(value)
    );
    on!(ui, BluetoothBridge, controller, on_switch_to_24g, |c| c
        .open_confirm(ConfirmAction::BtSwitchTo24g));
    on!(
        ui,
        BluetoothBridge,
        controller,
        on_start_dongle_binding,
        |c| c.open_confirm(ConfirmAction::BtDongleBinding)
    );
    on!(
        ui,
        BluetoothBridge,
        controller,
        on_start_coordinated_binding,
        |c| c.open_confirm(ConfirmAction::BtCoordinatedBinding)
    );

    // Firmware.
    on!(
        ui,
        FirmwareBridge,
        controller,
        on_select_target,
        |c, kind| c.select_firmware_target(kind.into())
    );
    on!(ui, FirmwareBridge, controller, on_browse_custom_ufw, |c| c
        .browse_custom_ufw());
    on!(
        ui,
        FirmwareBridge,
        controller,
        on_inspect_selected_ufw,
        |c| c.inspect_selected_firmware()
    );

    // Linux quirk.
    on!(ui, QuirkBridge, controller, on_refresh_status, |c| c
        .refresh_linux_quirk());
    on!(
        ui,
        QuirkBridge,
        controller,
        on_apply_dynamic_quirk_and_reset,
        |c| c.apply_linux_quirk()
    );
    on!(
        ui,
        QuirkBridge,
        controller,
        on_copy_text_snippet,
        |c, snippet| c.copy_snippet(&snippet)
    );
    on!(
        ui,
        QuirkBridge,
        controller,
        on_install_persistent_config,
        |c| c.install_linux_config()
    );
}

impl Controller {
    fn new(ui: &AppWindow, store: Arc<Store>) -> Rc<Self> {
        Rc::new(Self {
            store,
            ui: ui.as_weak(),
            usb: Worker::spawn("hecate-usb", UsbBackend::default()),
            bt: Worker::spawn("hecate-bluetooth", BtBackend::default()),
            clipboard: desktop::Clipboard::default(),
        })
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// Show `message` in the status line.
    fn report(&self, message: impl Into<StatusMessage>) {
        let message = message.into();
        self.store.update(|s| s.with_status(message));
    }

    /// Queue a job on the USB worker, counted in `busy.usb_jobs`.
    fn submit_usb(&self, job: impl FnOnce(&mut UsbBackend, &Arc<Store>) + Send + 'static) {
        let activity = ActivityGuard::enter(&self.store, Lane::Usb);
        let store = Arc::clone(&self.store);
        self.usb.submit(move |backend| {
            job(backend, &store);
            drop(activity);
        });
    }

    /// Queue a job on the Bluetooth worker, counted in `busy.bt_jobs`.
    fn submit_bt(&self, job: impl FnOnce(&mut BtBackend, &Arc<Store>) + Send + 'static) {
        let activity = ActivityGuard::enter(&self.store, Lane::Bt);
        let store = Arc::clone(&self.store);
        self.bt.submit(move |backend| {
            job(backend, &store);
            drop(activity);
        });
    }

    // -- navigation ----------------------------------------------------------

    /// Switch the window language; every text re-projects in the new locale.
    fn select_language(&self, index: i32) {
        match LanguagePreference::from_index(index) {
            Some(language) => self.store.update(|s| s.with_language(language)),
            None => self.store.resync_sections(Sections::LANGUAGE),
        }
    }

    fn select_device(&self, id: &str) {
        self.store.update(|s| s.with_selected(id));
        self.refresh_selected();
    }

    fn refresh_selected(&self) {
        let state = self.store.snapshot();
        match state.selected().map(|device| device.kind) {
            Some(DeviceKind::UsbHeadset) => self.refresh_headset(),
            Some(DeviceKind::UsbDongle) => self.refresh_dongle(),
            Some(DeviceKind::Bluetooth) => self.refresh_bluetooth(),
            // A UBOOT entry opens the firmware view; prepare its image.
            Some(DeviceKind::Uboot) if state.firmware.approved().is_none() => {
                self.inspect_selected_firmware();
            }
            Some(DeviceKind::Uboot) | None => {}
        }
    }

    /// Rescan both workers. When a scan selects an entry automatically (or
    /// the selected entry was never read), its telemetry is read right away
    /// on the worker that owns it.
    fn refresh_devices(&self, ble_scan: Option<Duration>) {
        self.report(if ble_scan.is_some() {
            StatusMessage::ScanningBluetooth
        } else {
            StatusMessage::ScanningDevices
        });
        self.submit_usb(move |backend, store| {
            let previous = store.snapshot().selected_id;
            rediscover_usb(store, backend);
            let state = store.snapshot();
            if let Some(kind) = discovery::needs_auto_refresh(&state, previous.as_deref()) {
                usb::auto_refresh_usb(store, backend, &state, kind);
            }
        });
        let known = known_bt_addresses(&self.store.snapshot());
        self.submit_bt(move |backend, store| {
            let snapshot = discover_bluetooth(ble_scan, &known);
            let previous = store.snapshot().selected_id;
            store.update(|state| {
                discovery::discovery_status(
                    &state.with_devices_of(&[DeviceKind::Bluetooth], snapshot.devices.clone()),
                    &snapshot.errors,
                )
            });
            let state = store.snapshot();
            match backends::bt_target(&state) {
                None => backend.close(),
                Some(target) => {
                    if discovery::needs_auto_refresh(&state, previous.as_deref())
                        == Some(DeviceKind::Bluetooth)
                    {
                        bluetooth::refresh_bluetooth_job(store, backend, target);
                    }
                }
            }
        });
    }

    // -- confirmation --------------------------------------------------------

    fn request_confirm(&self, id: &str) {
        match ConfirmAction::parse(id) {
            Some(action) => self.open_confirm(action),
            None => {
                if let Some(ui) = self.ui.upgrade() {
                    ui.global::<ShellBridge>().set_confirm_dialog_open(false);
                }
                self.report(InputError::UnknownConfirmAction(id.to_owned()));
            }
        }
    }

    /// Open the dialog; its text is projected from `AppState::confirm` in the
    /// current locale.
    fn open_confirm(&self, action: ConfirmAction) {
        let state = self.store.snapshot();
        let Some(ui) = self.ui.upgrade() else { return };
        match action.precondition(&state) {
            Ok(()) => {
                self.store.update(|s| s.with_confirm(Some(action)));
                // Project the text before the dialog becomes visible.
                self.store.render(&ui);
                ui.global::<ShellBridge>().set_confirm_dialog_open(true);
            }
            Err(reason) => {
                ui.global::<ShellBridge>().set_confirm_dialog_open(false);
                self.report(reason);
            }
        }
    }

    fn confirm_accepted(&self, id: &str) {
        self.store.update(|s| s.with_confirm(None));
        let Some(action) = ConfirmAction::parse(id) else {
            return self.report(InputError::UnknownConfirmAction(id.to_owned()));
        };
        if let Err(reason) = action.precondition(&self.store.snapshot()) {
            return self.report(reason);
        }
        self.execute(action);
    }

    fn execute(&self, action: ConfirmAction) {
        use ConfirmAction as A;
        use ExclusiveOp::BtCommand;
        use HidTarget::{Headset, Dongle};
        // The operation as status messages name it.
        let label = Action::Confirmed(action);
        match action {
            A::HeadsetSwitchMode(mode) => self.hid_disruptive(
                Headset,
                label,
                move |hid, role| hid.set_connection_mode(role, mode),
                After::Rediscover,
            ),
            A::HeadsetPairing => self.hid_disruptive(
                Headset,
                label,
                |hid, ch| hid.enter_pairing(ch),
                After::Nothing,
            ),
            A::CoordinatedPairing => self.coordinated_pairing(label),
            A::HeadsetClearBt => self.hid_disruptive(
                Headset,
                label,
                |hid, ch| hid.clear_bluetooth_bonds(ch),
                After::Nothing,
            ),
            A::HeadsetFactoryReset => self.hid_disruptive(
                Headset,
                label,
                |hid, ch| hid.factory_reset(ch),
                After::Rediscover,
            ),
            A::HeadsetEnterUboot => self.hid_disruptive(
                Headset,
                label,
                |hid, ch| hid.enter_bootloader(ch),
                After::AwaitUboot(FirmwareTarget::Headset),
            ),
            A::DonglePairing => self.hid_disruptive(
                Dongle,
                label,
                |hid, ch| hid.enter_pairing(ch),
                After::Nothing,
            ),
            A::DongleResetRecord => self.hid_disruptive(
                Dongle,
                label,
                |hid, _| hid.dongle_factory_reset(),
                After::Rediscover,
            ),
            A::DongleEnterUboot => self.hid_disruptive(
                Dongle,
                label,
                |hid, ch| hid.enter_bootloader(ch),
                After::AwaitUboot(FirmwareTarget::Dongle),
            ),
            // The headset leaves the 2.4G link; the follow-up re-reads the
            // dongle so the remote controls lock until it links again.
            A::DongleRemoteSwitchMode(mode) => self.hid_disruptive(
                Dongle,
                label,
                move |hid, ch| hid.set_connection_mode(ch, mode),
                After::Rediscover,
            ),
            A::DongleRemoteClearBt => self.hid_disruptive(
                Dongle,
                label,
                |hid, ch| hid.clear_bluetooth_bonds(ch),
                After::Nothing,
            ),
            A::BtSwitchTo24g => {
                self.bt_disruptive(label, BtCommand, None, |client| {
                    client.set_input_source(bt::InputSource::Radio2G4).map(drop)
                });
            }
            A::BtDongleBinding => {
                self.bt_disruptive(label, BtCommand, None, |client| client.bind_dongle());
            }
            A::BtCoordinatedBinding => {
                // Dongle pairing first, then the headset; one exclusive slot
                // spans both.
                let (done, wait) = mpsc::channel();
                if self.bt_disruptive(
                    label,
                    ExclusiveOp::CoordinatedBinding,
                    Some(wait),
                    |client| client.bind_dongle(),
                ) {
                    self.dongle_pairing_then(done);
                }
            }
            A::BtRepair => {
                self.bt_disruptive(label, BtCommand, None, |client| client.repair());
            }
            A::BtDisconnect => {
                self.bt_disruptive(label, BtCommand, None, |client| client.disconnect());
            }
            A::BtFactoryReset => {
                self.bt_disruptive(label, BtCommand, None, |client| client.factory_reset());
            }
            A::BtPowerOff => {
                self.bt_disruptive(label, BtCommand, None, |client| client.power_off());
            }
            A::StartUfwFlash => self.start_flash(),
        }
    }
}
