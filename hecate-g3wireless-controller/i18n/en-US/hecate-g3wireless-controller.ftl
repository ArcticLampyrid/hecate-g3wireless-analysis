# HECATE G3 Wireless controller — English (fallback catalog).
#
# `fl!` checks message IDs and arguments against this file at compile time.
# Every catalog must define exactly the same messages and attributes; the
# controller's tests enforce it.

## Shared fragments

list-separator = {"; "}
dot-separator = {" · "}
battery-percent = { $percent }%
size-bytes = { $kib } KB ({ $bytes } bytes)

## Language selector (endonyms are identical in every catalog)

language-system = Auto (System)
language-en-us = English
language-zh-cn = 简体中文

## Devices

device-kind-usb-headset = USB Headset
device-kind-usb-dongle = 2.4G Dongle
device-kind-bluetooth = Bluetooth Headset
device-kind-uboot = Firmware Update Mode

device-name-usb-headset = HECATE G3 Wireless
device-name-usb-dongle = HECATE G3 Dongle
device-name-bluetooth = HECATE G3 Wireless
device-name-uboot = Jieli UBOOT

device-identity-serial = Serial: { $serial }
device-identity-no-serial = Serial: none
device-identity-mac = MAC: { $mac }
device-header-title = { $name } — { $kind }

device-status-connected = Connected
device-status-needs-quirk = Needs compatibility setup
device-status-paired-disconnected = Paired (not connected)
device-status-connectable = Connectable
device-status-awaiting-flash = Awaiting flash
device-status-no-response = No response
device-status-disconnected = Disconnected
device-status-headset-connected = Headset connected
device-status-headset-disconnected = Headset not connected
device-status-headset-unknown = Headset status unknown

uboot-none = Not detected
uboot-ready = Ready
uboot-ambiguous = { $count } update-mode devices detected; select one on the left

## Exclusive hardware operations (used inside sentences)

exclusive-op-flash = firmware flashing
exclusive-op-uboot-handoff = entering update mode
exclusive-op-quirk-reset = the USB compatibility fix
exclusive-op-hid-command = the mode switch, pairing or reset
exclusive-op-bt-command = the Bluetooth mode switch, pairing or reset
exclusive-op-coordinated-binding = pairing the headset and the dongle

## Sound values

scene-mode-music = Music mode
scene-mode-game = Game mode
eq-preset-pop = Pop
eq-preset-classical = Classical
eq-preset-rock = Rock
eq-preset-custom = Custom equalizer
eq-band-100 = 100 Hz Bass
eq-band-500 = 500 Hz Low mids
eq-band-2000 = 2 kHz High mids
eq-band-8000 = 8 kHz Treble
eq-gain = Gain: { $gain } dB
eq-q = Q: { $q }
prompt-volume-level = Volume: { $level } / { $max }
auto-off-option =
    { $minutes ->
        [0] Off
       *[other] { $minutes } min
    }
auto-off-badge =
    { $minutes ->
        [0] Auto-off disabled
       *[other] Auto-off in { $minutes } min
    }

## Operations, as named in status messages

action-switch-mode =
    { $mode ->
        [bluetooth] Switching the headset to Bluetooth mode
        [usb] Switching the headset to USB mode
       *[wireless] Switching the headset to 2.4G mode
    }
action-headset-pairing = Starting 2.4G pairing on the headset
action-coordinated-pairing = Pairing the headset and the dongle
action-clear-bt = Clearing the headset's Bluetooth pairings
action-headset-factory-reset = Resetting the headset to factory settings
action-headset-enter-uboot = Putting the headset into update mode
action-dongle-pairing = Starting pairing on the dongle
action-dongle-reset = Resetting the dongle
action-dongle-enter-uboot = Putting the dongle into update mode
action-bt-repair = Re-entering Bluetooth pairing
action-bt-disconnect = Disconnecting Bluetooth
action-bt-reset = Resetting the headset
action-bt-power-off = Powering off the headset
action-flash = Flashing the firmware
action-refresh-headset = Refreshing the headset status
action-refresh-dongle = Refreshing the dongle status
action-refresh-bluetooth = Refreshing the Bluetooth headset status
action-sound-prompt =
    { $profile ->
        [game] Playing the game mode prompt
       *[music] Playing the music mode prompt
    }
action-onboard-eq =
    { $enabled ->
        [on] Turning on the onboard EQ
       *[off] Turning off the onboard EQ
    }
action-prompt-volume = Setting the prompt volume
action-auto-off = Setting auto-off
action-rename = Renaming the device
action-scene-mode = Setting the sound mode
action-eq-preset = Setting the equalizer preset
action-apply-custom-eq = Applying the custom equalizer
action-reset-custom-eq = Restoring the custom equalizer defaults
action-apply-quirk = Applying the USB compatibility fix
action-install-quirk = Writing the persistent configuration

## Status line

status-ready = Ready
status-cancelled = Operation cancelled
status-scanning-devices = Detecting devices…
status-scanning-bluetooth = Scanning for Bluetooth devices…
status-in-progress = { $action }…
status-quirk-applying = Writing the USB compatibility parameter and device access permissions and resetting the devices (administrator authorization may be required)…
status-quirk-installing = Writing the persistent configuration (administrator authorization may be required)…
status-waiting-uboot = Waiting for the device to enter update mode…
status-flash-running = Flashing firmware; do not disconnect the device or close the window
status-failed = { $action } failed: { $error }
status-discovery-none = Scan complete: no devices detected
status-discovery-found = Scan complete: { $devices }
status-discovery-entry = { $kind } { $count }
status-with-errors = { $summary }; { $errors }
status-close-blocked = Do not close the window during { $operation }!
status-close-blocked-flash = Firmware update in progress; do not close the window!
status-no-firmware-selected = No firmware file selected
status-firmware-rejected = Firmware verification failed: { $verdict }
status-pairing-started = { $headset }; { $dongle }; refresh the dongle status once pairing completes

discovery-error-usb = USB device detection failed
discovery-error-uboot = Update-mode device detection failed
discovery-error-bluetooth = Bluetooth device detection failed
discovery-error-ble = Bluetooth scan failed

delivery-sent = { $action }: command sent
delivery-no-reply = { $action }: the device did not reply; the operation may have run. Refresh the status to check and do not repeat it
delivery-write-failed = { $action }: sending failed; reconnect the device and refresh the status to check
pairing-target-headset = Headset
pairing-target-dongle = Dongle

success-headset-refreshed = Headset status refreshed
success-dongle-refreshed =
    { $linked ->
        [yes] Dongle and headset status refreshed
       *[no] Dongle status refreshed (headset not connected)
    }
success-bluetooth-refreshed = Bluetooth headset status refreshed
success-sound-prompt =
    { $profile ->
        [game] Played the game mode prompt (onboard EQ unchanged)
       *[music] Played the music mode prompt (onboard EQ unchanged)
    }
success-onboard-eq =
    { $enabled ->
        [on] Onboard EQ turned on
       *[off] Onboard EQ turned off
    }
success-prompt-volume = Prompt volume set to { $level }
success-auto-off =
    { $minutes ->
        [0] Auto-off disabled
       *[other] Auto-off set to { $minutes } min
    }
success-renamed = Device name changed to "{ $name }"; reconnect Bluetooth for it to take effect
success-scene-mode = Switched to { $mode }
success-eq-preset = Equalizer switched to { $preset }
success-custom-eq-applied = Custom equalizer applied
success-custom-eq-reset = Custom equalizer restored to defaults
success-link-dropped = { $action }: command sent, Bluetooth link closed
success-uboot-ready = The device is in update mode; flashing can start
success-flash-completed = Firmware flashing complete
success-firmware-validated = Firmware verified: { $source }
success-copied = Copied to the clipboard

telemetry-field-failed = { $field } could not be read
telemetry-field-device-status = Device status
telemetry-field-mac = MAC address
telemetry-field-dongle-firmware = Dongle firmware
telemetry-field-firmware-version = Firmware version
telemetry-field-battery = Battery level
telemetry-field-device-name = Device name
telemetry-field-prompt-volume = Prompt volume
telemetry-field-sound-mode = Sound mode
telemetry-field-eq-preset = Equalizer preset
telemetry-field-custom-eq = Custom equalizer
telemetry-field-auto-off = Auto-off

warning-partial-refresh =
    { $device ->
        [dongle] Dongle status partially refreshed: { $fields }
        [bluetooth] Bluetooth headset status partially refreshed: { $fields }
       *[headset] Headset status partially refreshed: { $fields }
    }
warning-not-applied = { $action } did not take effect; showing the headset's current settings
warning-custom-eq-partial = The custom equalizer did not fully take effect; showing the headset's current settings
warning-custom-eq-preset = The custom equalizer was written, but the headset still uses { $preset }
warning-uboot-not-ready = The device is in update mode, but the firmware is not ready: { $verdict }
warning-firmware-source-changed = The firmware source changed after verification or has not passed it; it was verified again. Start flashing again once it passes
warning-copy-failed = Copy failed: { $error }; select the text and copy it manually

## Preconditions and input checks

precondition-busy = Wait for { $operation } to finish first
precondition-exclusive-busy = Wait for { $active } to finish before { $requested }
precondition-quirk-busy = The system compatibility setup is running; wait for it to finish
precondition-quirk-busy-before = Wait for the system compatibility setup to finish before { $requested }
precondition-usb-paused = USB operations are paused during { $operation }
precondition-device-missing = No { $kind } detected; the operation cannot run
precondition-headset-not-linked = The headset is not connected to the dongle; the operation cannot run
precondition-flash-in-progress = Flashing is already in progress
precondition-firmware-not-approved = The selected firmware has not passed verification
precondition-uboot-ambiguous = Several update devices detected; select the one to flash on the left first
precondition-no-flash-target = No update-mode device detected and no { $kind } connected; cannot flash

input-unknown-confirm = Unknown confirmation action { $id }
input-unsupported-mode = Unsupported connection mode
input-unknown-sound-mode = Unknown sound mode { $value }
input-unknown-eq-preset = Unknown equalizer preset { $value }
input-unsupported-auto-off = Unsupported auto-off duration: { $minutes } min
input-invalid-device-name = The device name must not be empty and may use at most { $limit } bytes
input-eq-gain-out-of-range = Equalizer gain { $gain } dB is out of range
input-firmware-path-missing = Choose a firmware file

## Errors

error-device-not-attached = Device not connected
error-device-ambiguous = Several devices of the same type detected; select the one to use on the left
error-device-restricted =
    { $platform ->
        [linux] The device is connected in restricted mode; fix it in "Linux USB Compatibility"
       *[other] The device is connected in restricted mode; replug the device
    }
error-device-timeout = The device did not answer
error-device-in-use = The device is in use by another program; close other headset software
error-device-rejected = The device rejected the operation
error-device-io = Cannot communicate with the device; replug it and retry
error-device-protocol = The device returned unrecognized data
error-setting-rejected = The device rejected the setting
error-headset-timeout = The headset did not answer
error-link-lost = The Bluetooth link was lost
error-bt-connect = Cannot connect to the headset; make sure it is on and in Bluetooth mode
error-tool-missing = Missing system component { $tool }
error-peer-not-found = Headset not found
error-unsupported = This system does not support the operation
error-bluetooth-service = The system Bluetooth service returned an error
error-headset-protocol = The headset returned unrecognized data
error-invalid-bt-address = Invalid Bluetooth address
error-ble-unavailable = Bluetooth Low Energy control is only available on Linux; use a classic Bluetooth connection
error-session-unavailable = Bluetooth session unavailable
error-uboot-inventory = Cannot detect update-mode devices
error-uboot-ambiguous = { $count } new update-mode devices appeared; select the one to flash on the left
error-uboot-timeout = Timed out waiting for the device to enter update mode; replug the device and retry
error-uboot-access =
    { $platform ->
        [linux] Cannot open the update-mode device; click "Fix now" or "Write persistent configuration" in "Linux USB Compatibility" to grant device access
       *[other] Cannot open the update-mode device; check the device access permissions
    }
error-flash-write = An error occurred while writing; keep the device connected and start the update again
error-firmware-unreadable = Cannot read { $path }
error-firmware-modified = { $path } changed after verification; select the file again
error-quirk-unsupported = Only Linux needs this setting
error-elevation-unavailable = Cannot request administrator authorization (pkexec not found); copy the configuration below and write it manually
error-authorization-cancelled = Administrator authorization cancelled
error-quirk-command = Execution failed; copy the configuration below and write it manually

## Linux quirk panel

quirk-applied-no-devices = USB compatibility parameter and device access permissions are active
quirk-applied-reconnected = USB compatibility parameter and device access permissions are active; the devices reconnected
quirk-applied-restricted = The USB compatibility parameter was written, but the device still connects in restricted mode; replug the device
quirk-installed-builtin = Device access rule written (active now). This kernel does not read module configuration; add the kernel command-line parameter to the boot configuration and reboot.
quirk-installed-module = Device access rule written (active now) and module configuration written (active after reboot).
quirk-ports-line = Connected devices: { $ports }
quirk-ports-waiting = waiting for detection…
quirk-ports-none = no headset or dongle detected
quirk-port =
    { $role ->
        [dongle] Dongle (port { $port })
       *[headset] Headset (port { $port })
    }
quirk-port-restricted =
    { $role ->
        [dongle] Dongle (port { $port }, restricted mode)
       *[headset] Headset (port { $port }, restricted mode)
    }
quirk-port-uboot = Jieli UBOOT ({ $path })
quirk-port-separator = {", "}

## Firmware

firmware-source-bundled-headset = Bundled headset firmware
firmware-source-bundled-dongle = Bundled dongle firmware
firmware-source-unset = No firmware file selected

ufw-verdict-pending = Verifying…
ufw-verdict-unreadable = Cannot read this file
ufw-verdict-not-a-package = Not a valid firmware file
ufw-verdict-unusable = This firmware file cannot be used for an update
ufw-verdict-passed = Verification passed

ufw-chip = { $chip } (compatible families: { $families })
ufw-families-none = none
ufw-no-variants = No usable image variant
ufw-variants = Selected automatically by device alignment: { $variants }
ufw-variant = { $entry } ({ $alignment }-byte alignment, { $size })
ufw-integrity =
    { $total } entries, { $verified } passed CRC; EOFFSET { $eoffset }; { $params ->
        [yes] flash parameter table decoded
       *[no] no params_flash.bin
    }
ufw-preparation-failed = Image preparation failed: { $error }
ufw-no-loader = No matching RAM loader
ufw-loader = resources/loaders/{ $name }.bin bundled ({ $bytes } bytes)

flash-stage-line = Current stage: { $stage }
flash-stage-ready = Ready
flash-stage-preparing = Preparing to flash…
flash-stage-preparing-image = Preparing the firmware
flash-stage-entering-uboot = { $kind } entering update mode
flash-stage-connecting = Connecting to the update-mode device
flash-stage-phase = { $phase } ({ $completed }/{ $total })
flash-stage-completed = Flashing complete; the device restarts automatically
flash-stage-failed = Flashing failed: { $error }

flash-phase-discover = Identifying the device
flash-phase-ram-upload = Loading the updater
flash-phase-ram-readback = Verifying the updater
flash-phase-ram-execute = Starting the updater
flash-phase-handshake = Establishing the connection
flash-phase-product-check = Checking the device model
flash-phase-plan = Preparing to write
flash-phase-program = Writing the firmware
flash-phase-reset = Restarting the device
flash-phase-complete = Complete

flash-log-started = [Start] { $source }
flash-log-validated = [Verify] { $source } — { $verdict }
flash-log-stage = [Stage] { $stage }
flash-log-completed = [Done] Wrote { $size }; write verification { $verified ->
        [yes] passed
       *[no] not performed
    }
flash-log-failed = [Failed] { $error }

## Confirmation dialog

-check-afterwards = Receiving the command does not mean the operation has finished; click "Refresh status" afterwards to check.
-pair-together-hint = Put the dongle into pairing at the same time, or use "Pair headset and dongle together".
-clear-bt-warning = Afterwards, pair "HECATE G3无线版" again in the Bluetooth settings of the computer or phone. The headset may disconnect.

confirm-headset-switch-mode =
    { $mode ->
        [bluetooth] Switch the headset to Bluetooth mode?
       *[wireless] Switch the headset to 2.4G mode?
    }
    .description = The headset leaves its current USB connection and switches its working mode.
    .warning =
        { $mode ->
            [bluetooth] After switching, connect the headset in the Bluetooth settings of the computer or phone. Returning to USB mode may require replugging the headset.
           *[wireless] After switching, the headset connects through the 2.4G dongle. Returning to USB mode may require replugging the headset.
        }
confirm-headset-pairing = Start 2.4G pairing on the headset?
    .description = The headset starts searching for a 2.4G dongle. { -pair-together-hint }
    .warning = { -check-afterwards }
confirm-coordinated-pairing = Pair the headset and the dongle?
    .description = The headset and the dongle enter 2.4G pairing together; both must be connected to this computer.
    .warning = { -check-afterwards } The pairing result is shown by the headset connection status on the dongle page.
confirm-clear-bt = Clear the headset's Bluetooth pairings?
    .description = The Bluetooth pairings the headset stores for computers, phones and other devices are cleared.
    .warning = { -clear-bt-warning }
confirm-headset-factory-reset = Reset the headset to factory settings?
    .description = All headset settings return to their defaults.
    .warning = The headset disconnects and powers off; turn it on again manually.
confirm-headset-enter-uboot = Put the headset into update mode?
    .description = The headset leaves its current connection and waits in firmware update mode for flashing.
    .warning = Until the update finishes or the headset is power-cycled, it cannot play audio or change other settings.
confirm-dongle-pairing = Start pairing on the dongle?
    .description = The dongle starts searching for the headset. Put the headset into 2.4G pairing at the same time, or use "Pair headset and dongle together".
    .warning = { -check-afterwards }
confirm-dongle-reset = Reset the dongle?
    .description = The headset pairing record stored in the dongle is cleared.
    .warning = Afterwards, pair the headset and the dongle again.
confirm-dongle-enter-uboot = Put the dongle into update mode?
    .description = The dongle leaves its current connection and waits in firmware update mode for flashing.
    .warning = Until the update finishes or the dongle is replugged, it cannot connect to the headset.
confirm-remote-switch-mode =
    { $mode ->
        [usb] Switch the headset to USB mode?
       *[bluetooth] Switch the headset to Bluetooth mode?
    }
    .description = The headset leaves its 2.4G link with the dongle and switches its working mode.
    .warning =
        { $mode ->
            [usb] After switching, the headset disconnects from the dongle; connect the headset to the computer with a USB cable.
           *[bluetooth] After switching, the headset disconnects from the dongle; connect the headset in the Bluetooth settings of the computer or phone.
        }
confirm-bt-switch-24g = Switch the headset to 2.4G mode?
    .description = The headset leaves its Bluetooth connection and switches to 2.4G mode.
    .warning = The result is shown by the headset connection status on the dongle page.
confirm-bt-dongle-binding = Start 2.4G pairing on the headset?
    .description = The headset leaves its Bluetooth connection and starts searching for a 2.4G dongle.
    .warning = { -pair-together-hint }
confirm-bt-coordinated-binding = Pair the headset and the dongle?
    .description = The headset and the dongle enter 2.4G pairing together; the dongle must be connected to this computer.
    .warning = The headset leaves its Bluetooth connection. { -check-afterwards }
confirm-bt-repair = Re-enter Bluetooth pairing on the headset?
    .description = The headset leaves its current Bluetooth connection and waits for a new device to pair.
    .warning = Current Bluetooth audio and control are interrupted.
confirm-bt-disconnect = Disconnect Bluetooth?
    .description = The headset disconnects its Bluetooth link with this computer.
    .warning = Afterwards, reconnect the headset in the system Bluetooth settings.
confirm-bt-factory-reset = Reset the headset?
    .description = The headset resets and the current Bluetooth connection drops.
    .warning = Whether the reset clears pairings and settings is not yet established; reconnect afterwards and check the settings.
confirm-bt-power-off = Power off the headset?
    .description = The headset powers off.
    .warning = Turn it on again manually afterwards.
confirm-start-flash = Start flashing the firmware?
    .description =
        Firmware: { $source }
        Size: { $size }
        { $route }
        The device model is checked before writing; a mismatch aborts automatically.
    .warning = Do not cut power or unplug the device while flashing! Passing verification only means the file is intact, not that its source is trustworthy.
confirm-flash-route-uboot = It is written to the device currently in update mode.
confirm-flash-route-enter = The { $kind } enters update mode first, then writing starts.

## File picker

file-picker-title = Choose a firmware file
file-picker-firmware = Firmware files
file-picker-all = All files

## Command line

cli-device-count =
    { $count ->
        [one] 1 device
       *[other] { $count } devices
    }
cli-battery = battery { $battery }
cli-descriptor-unverified = vendor HID descriptor not verified; see --quirk-status
cli-warning = warning: { $message }
cli-ufw-valid = valid
cli-ufw-chip = chip
cli-ufw-size = image size
cli-ufw-images = images
cli-ufw-integrity = integrity
cli-ufw-loaders = loaders
cli-ufw-entries = entries

## Window texts (the Slint `Texts` global; defaults in ui/i18n.slint)

ui-app-title = HECATE G3 Wireless Controller
ui-quirk-view-title = Linux USB Compatibility
ui-no-device-selected = No device selected
ui-quirk-banner-title = Linux USB compatibility parameters are not active
ui-quirk-banner-message = Devices may connect in restricted mode, leaving some features unavailable. Open the compatibility settings to fix it in one step without replugging.
ui-quirk-banner-action = Open fix
ui-welcome-title = Welcome to the HECATE G3 Wireless Controller
ui-welcome-subtitle = Plug in the headset or the 2.4G dongle, or connect over Bluetooth, and the device appears in the list on the left.
ui-welcome-body =
    All three connection types can be used at the same time and switched from the list on the left:
    • USB headset: view its status and adjust sound and prompt tones.
    • 2.4G dongle: query the dongle even while the headset is off, and control the linked headset remotely.
    • Bluetooth headset: read and adjust sound, equalizer and auto-off.
ui-detecting = Detecting…
ui-refresh-devices = Refresh devices
ui-open-quirk-settings = Open Linux USB compatibility settings

ui-brand = HECATE G3 Controller
ui-theme-light = Light
ui-theme-dark = Dark
ui-language = Language
ui-scanning = Scanning…
ui-scan-bluetooth = Scan Bluetooth
ui-device-list = Devices
ui-no-devices-title = No devices detected
ui-no-devices-hint = Connect the headset, the 2.4G dongle or the Bluetooth headset, then click "Refresh devices" to detect again.
ui-quirk-active-summary = USB compatibility parameters active
ui-quirk-needs-fix-summary = USB compatibility parameters need fixing
ui-badge-ok = OK
ui-badge-needs-fix = Fix needed

ui-prompt-volume = Prompt volume
ui-mute = Mute
ui-default-volume = Default
ui-auto-off = Auto-off
ui-confirm-execute = Confirm
ui-cancel = Cancel
ui-confirm-high-risk = High-risk operation
ui-confirm-badge = Confirmation
ui-confirm-banner-title = Check before continuing

ui-device-status = Device status
ui-serial-number = Serial number
ui-firmware-version = Firmware version
ui-battery-level = Battery
ui-headset-mac = Headset MAC address
ui-working = Working…
ui-refresh-status = Refresh status
ui-sound-settings = Sound settings
ui-onboard-eq-title = Onboard EQ switch
ui-onboard-eq-description = Enables or bypasses the headset's built-in hardware EQ (the preset is chosen with the headset buttons or over Bluetooth). Turn the onboard EQ off when using THX, PipeWire or a system equalizer to avoid stacking two sound effects.
ui-onboard-eq-on = Turn on onboard EQ
ui-onboard-eq-off = Turn off onboard EQ
ui-sound-prompt-title = Play sound-mode prompt (no actual switch)
ui-sound-prompt-description = The firmware only plays a voice prompt; it does not switch or enable the onboard EQ (the official driver uses it to announce the PC software's sound mode).
ui-music-prompt = Music mode prompt
ui-game-prompt = Game mode prompt
ui-general-settings = General settings
ui-connection-maintenance = Connection and maintenance
ui-connection-mode = Connection mode
ui-switch-to-24g = Switch to 2.4G mode
ui-switch-to-bluetooth = Switch to Bluetooth mode
ui-switch-to-usb = Switch to USB mode
ui-pairing-24g = 2.4G pairing
ui-headset-24g-pairing = Start 2.4G pairing on headset
ui-pair-together = Pair headset and dongle together
ui-maintenance = Maintenance
ui-clear-bt-pairings = Clear headset Bluetooth pairings
ui-factory-reset = Factory reset
ui-headset-enter-uboot = Put headset into update mode

ui-status-connected = { device-status-connected }
ui-status-needs-quirk = { device-status-needs-quirk }
ui-linked-headset = Linked headset
ui-not-connected = Not connected
ui-headset-not-linked-title = Headset not linked to the dongle
ui-headset-not-linked-message = Turn the headset on and switch it to 2.4G mode, then refresh the status. Dongle settings and maintenance are unaffected.
ui-headset-connection-mode = Headset connection mode
ui-dongle-pairing = Start pairing on dongle
ui-reset-dongle = Reset dongle
ui-dongle-enter-uboot = Put dongle into update mode

ui-headset-not-connected = Headset not connected
ui-bt-connecting = Connecting to the headset, please wait…
ui-bt-connect-hint = Make sure the headset is on and in Bluetooth mode, then refresh the status.
ui-device-name = Device name
ui-device-name-placeholder = Enter a new device name
ui-save-name = Save name
ui-rename-hint = Reconnect Bluetooth for the new name to take effect.
ui-sound-and-eq = Sound and equalizer
ui-sound-mode = Sound mode
ui-music-mode = { scene-mode-music }
ui-music-mode-description = For everyday music and video
ui-game-mode = { scene-mode-game }
ui-game-mode-description = Sharper footstep direction and spatial positioning
ui-eq-preset = Equalizer preset
ui-eq-pop = { eq-preset-pop }
ui-eq-pop-description = Emphasizes vocals and punchy bass
ui-eq-classical = { eq-preset-classical }
ui-eq-classical-description = Wide soundstage and instrument separation
ui-eq-rock = { eq-preset-rock }
ui-eq-rock-description = Stronger bass impact and treble transients
ui-eq-custom = { eq-preset-custom }
ui-eq-custom-description = Uses the four bands below
ui-restore-defaults = Restore defaults
ui-re-pair-bluetooth = Re-enter Bluetooth pairing
ui-disconnect-bluetooth = Disconnect Bluetooth
ui-power-off = Power off headset
ui-reset-headset = Reset headset

ui-fw-select-title = Choose device and firmware
ui-fw-target = Device to update
ui-fw-target-headset = Headset
ui-fw-target-headset-description = Update the headset's own firmware
ui-fw-target-dongle = 2.4G dongle
ui-fw-target-dongle-description = Update the 2.4G dongle's firmware
ui-fw-source = Firmware source
ui-fw-bundled = Use bundled firmware
ui-fw-bundled-headset = Use the headset firmware shipped with the app
ui-fw-bundled-dongle = Use the dongle firmware shipped with the app
ui-fw-local = Choose a local firmware file
ui-fw-local-description = Pick a firmware file on this computer
ui-fw-path-placeholder = Firmware file path
ui-browse = Browse…
ui-fw-status-title = Firmware and device status
ui-fw-size = Firmware size
ui-fw-verdict = Verification
ui-fw-update-device = Update device
ui-fw-start-title = Start update
ui-fw-flashing-warning = Writing firmware. Do not disconnect USB!
ui-fw-before-update = Before updating
ui-fw-flash-note = Keep the USB cable connected while flashing. The device restarts automatically afterwards and returns to normal mode.
ui-fw-start-flash = Start flashing firmware
ui-fw-log = Update log

ui-copy = Copy
ui-quirk-status-title = USB compatibility status
ui-quirk-all-ok = Compatibility settings active
ui-quirk-needs-fix = Fix needed
ui-quirk-headset = Headset compatibility
ui-quirk-dongle = Dongle compatibility
ui-quirk-active = Active
ui-quirk-inactive = Inactive
ui-quirk-recognition = Device recognition
ui-quirk-recognition-ok = Normal
ui-quirk-restricted = Restricted mode
ui-quirk-result = Result
ui-quirk-rescan = Detect again
ui-quirk-fix-now = Fix now
ui-quirk-fix-now-description = Writes the USB compatibility parameter, configures device access permissions and resets the attached devices; takes effect immediately.
ui-requires-admin = Requires administrator authorization
ui-quirk-persistent-title = Persistent configuration
ui-quirk-persistent-description = The two items below serve different purposes and do not replace each other; configure both.
ui-quirk-access-title = 1. Device access permissions
ui-quirk-access-description = Lets regular users access the headset, the dongle and update-mode devices directly, without administrator rights each time.
ui-quirk-udev-title = Device access rule — /etc/udev/rules.d/70-hecate-g3.rules
ui-copy-rule = Copy rule
ui-quirk-param-title = 2. USB compatibility parameter
ui-quirk-param-description = Makes the devices connect with full functionality every time they are plugged in. The two forms below have the same effect; which one applies depends on how the kernel loads the USB core module, so use only the one that fits this computer.
ui-quirk-modprobe-title = Module configuration — /etc/modprobe.d/hecate-g3.conf
ui-copy-config = Copy configuration
ui-quirk-cmdline-title = Kernel command line — add to the boot configuration and reboot
ui-copy-parameter = Copy parameter
ui-fits-here = Applies to this computer
ui-not-applicable-here = Not applicable here
ui-not-needed-here = Not needed here
ui-quirk-install = Write persistent configuration
