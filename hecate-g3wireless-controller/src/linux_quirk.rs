//! Linux USB enumeration quirk for the HECATE G3 Wireless dongle and headset.
//!
//! Both `35BB:A220` and `35BB:A21F` classify the host by the first
//! configuration-descriptor `wLength` after a bus reset: Windows requests
//! `18 / 255`, stock Linux requests `18 / 9`. Only the Windows sequence makes
//! the firmware expose the vendor HID collections and, on the dongle, pass
//! wireless `D0`/`ED` replies through its `host_type == 1` gate.
//!
//! The `r` flag of `usbcore.quirks` (`USB_QUIRK_CONFIG_INTF_STRINGS`) makes the
//! kernel request 255 bytes on the first configuration read. The parameter only
//! affects future enumerations, so the device's hub port must be cycled:
//!
//! ```text
//! usbcore.quirks=35bb:a220:r,35bb:a21f:r
//! ```
//!
//! This module inspects the live state through libudev (falling back to a
//! plain sysfs walk, which tests also run against a synthetic tree), builds
//! the exact shell recipe,
//! applies it directly when root or through `pkexec sh -c ...` otherwise, and
//! offers persistent kernel-cmdline, modprobe and udev recommendations.
//!
//! References: `docs/firmware/usb-descriptor-host-classifier.md`,
//! `docs/hardware/linux-usb-enumeration-remediation.md`,
//! `docs/protocol/hecate-hid-protocol.md`.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::hid::protocol::{DeviceRole, HEADSET_PRODUCT_ID, DONGLE_PRODUCT_ID, VENDOR_ID};

/// `usbcore` module parameter that accepts `vid:pid:flags` entries.
pub const QUIRKS_PARAMETER: &str = "/sys/module/usbcore/parameters/quirks";
/// USB device and interface sysfs tree.
pub const USB_DEVICES: &str = "/sys/bus/usb/devices";
/// HID raw class, where report descriptors are exposed.
pub const HIDRAW_CLASS: &str = "/sys/class/hidraw";

/// `USB_QUIRK_CONFIG_INTF_STRINGS`: request 255 bytes for the first
/// configuration descriptor read.
pub const CONFIG_INTF_STRINGS_FLAG: char = 'r';
/// Observed length of the vendor HID report descriptor.
pub const VENDOR_DESCRIPTOR_LEN: usize = 39;

/// Kernel command-line option for a built-in `usbcore`.
pub const KERNEL_CMDLINE_OPTION: &str = "usbcore.quirks=35bb:a220:r,35bb:a21f:r";
/// Persisted module option when `usbcore` is a loadable module.
pub const MODPROBE_CONF_PATH: &str = "/etc/modprobe.d/hecate-g3.conf";
/// Udev access rule for the two vendor HID collections.
pub const UDEV_RULE_PATH: &str = "/etc/udev/rules.d/70-hecate-g3.rules";

/// The two affected USB identities.
pub const TARGETS: [(u16, u16); 2] = [
    (VENDOR_ID, DONGLE_PRODUCT_ID),
    (VENDOR_ID, HEADSET_PRODUCT_ID),
];

// -------------------------------------------------------------------------
// Quirks parameter
// -------------------------------------------------------------------------

/// One `vid:pid:flags` entry of `usbcore.quirks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuirkSpec {
    pub vendor_id: u16,
    pub product_id: u16,
    pub flags: String,
}

impl QuirkSpec {
    pub fn has_flag(&self, flag: char) -> bool {
        self.flags.contains(flag)
    }

    pub fn id(&self) -> (u16, u16) {
        (self.vendor_id, self.product_id)
    }
}

/// Parse the comma-separated `usbcore.quirks` text.
///
/// Malformed entries are skipped here; [`quirks_with_flag`] preserves them
/// verbatim when rewriting the parameter.
pub fn parse_quirks_parameter(text: &str) -> Vec<QuirkSpec> {
    text.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter_map(parse_quirk_entry)
        .collect()
}

fn parse_quirk_entry(entry: &str) -> Option<QuirkSpec> {
    let mut parts = entry.split(':');
    let vendor_id = parse_hex_u16(parts.next()?.trim())?;
    let product_id = parse_hex_u16(parts.next()?.trim())?;
    let flags = parts.next().unwrap_or("").trim().to_owned();
    if parts.next().is_some() {
        return None;
    }
    Some(QuirkSpec {
        vendor_id,
        product_id,
        flags,
    })
}

fn parse_hex_u16(text: &str) -> Option<u16> {
    let text = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u16::from_str_radix(text, 16).ok()
}

fn parse_hex_u32(text: &str) -> Option<u32> {
    let text = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u32::from_str_radix(text, 16).ok()
}

/// Effective flags for one device, unioned across duplicate entries.
pub fn quirk_flags(text: &str, vendor_id: u16, product_id: u16) -> Option<String> {
    let mut flags = String::new();
    let mut found = false;
    for spec in parse_quirks_parameter(text) {
        if spec.id() == (vendor_id, product_id) {
            found = true;
            for flag in spec.flags.chars() {
                if !flags.contains(flag) {
                    flags.push(flag);
                }
            }
        }
    }
    found.then_some(flags)
}

pub fn has_quirk_flag(text: &str, vendor_id: u16, product_id: u16, flag: char) -> bool {
    quirk_flags(text, vendor_id, product_id).is_some_and(|flags| flags.contains(flag))
}

/// Return `text` with `r` guaranteed for every target, preserving all other
/// entries and flags. This is what gets written back to sysfs.
pub fn quirks_with_flag(text: &str, targets: &[(u16, u16)]) -> String {
    let mut entries: Vec<String> = text
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect();
    for &(vendor_id, product_id) in targets {
        let mut found = false;
        for entry in &mut entries {
            if let Some(spec) = parse_quirk_entry(entry) {
                if spec.id() == (vendor_id, product_id) {
                    found = true;
                    if !spec.has_flag(CONFIG_INTF_STRINGS_FLAG) {
                        entry.push(CONFIG_INTF_STRINGS_FLAG);
                    }
                }
            }
        }
        if !found {
            entries.push(format!(
                "{vendor_id:04x}:{product_id:04x}:{CONFIG_INTF_STRINGS_FLAG}"
            ));
        }
    }
    entries.join(",")
}

// -------------------------------------------------------------------------
// sysfs scan
// -------------------------------------------------------------------------

/// Presence of the vendor HID report descriptor for an attached device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VendorDescriptorState {
    /// A descriptor with `06 01 FF 09 01` was found.
    Present { length: usize },
    /// A descriptor was read but lacks the vendor usage pair.
    Missing,
    /// No hidraw descriptor could be attributed to the device.
    Unreadable,
}

impl VendorDescriptorState {
    pub fn is_present(self) -> bool {
        matches!(self, Self::Present { .. })
    }

    /// Exactly the observed 39-byte vendor descriptor.
    pub fn matches_expected_length(self) -> bool {
        matches!(self, Self::Present { length } if length == VENDOR_DESCRIPTOR_LEN)
    }
}

/// One attached HECATE USB device with its hub port control paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HecateUsbDevice {
    pub role: DeviceRole,
    pub vendor_id: u16,
    pub product_id: u16,
    pub sysfs_name: String,
    pub busnum: Option<u32>,
    pub devnum: Option<u32>,
    pub product: Option<String>,
    pub serial: Option<String>,
    /// Canonical hub port device directory, for example
    /// `/sys/devices/.../usb3-port2`.
    pub port: Option<PathBuf>,
    /// `port/disable`; writing `1` removes the device from the bus.
    pub port_disable: Option<PathBuf>,
    /// `/sys/bus/usb/devices/<name>/authorized`, the weaker fallback.
    pub authorized: Option<PathBuf>,
    pub vendor_descriptor: VendorDescriptorState,
}

impl HecateUsbDevice {
    pub fn sysfs_path(&self) -> PathBuf {
        Path::new(USB_DEVICES).join(&self.sysfs_name)
    }

    pub fn label(&self) -> String {
        match &self.product {
            Some(product) if !product.is_empty() => {
                format!("{} {} ({})", self.role, self.sysfs_name, product)
            }
            _ => format!("{} {}", self.role, self.sysfs_name),
        }
    }
}

/// Live state of the quirk parameter and every attached target.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsbScan {
    pub platform_supported: bool,
    pub quirks_parameter: Option<String>,
    pub quirks_error: Option<String>,
    pub devices: Vec<HecateUsbDevice>,
    pub hidraw_descriptors: usize,
}

impl UsbScan {
    pub fn missing_quirks(&self) -> Vec<(u16, u16)> {
        let text = self.quirks_parameter.as_deref().unwrap_or("");
        TARGETS
            .into_iter()
            .filter(|(vendor_id, product_id)| {
                !has_quirk_flag(text, *vendor_id, *product_id, CONFIG_INTF_STRINGS_FLAG)
            })
            .collect()
    }

    pub fn all_quirks_present(&self) -> bool {
        self.missing_quirks().is_empty()
    }

    /// Every attached `35bb:*` device exposes its vendor descriptor; `true`
    /// when none is attached, which proves nothing about a future enumeration.
    pub fn attached_descriptors_present(&self) -> bool {
        self.devices
            .iter()
            .all(|device| device.vendor_descriptor.is_present())
    }

    /// Unique port-disable files, preserving device order.
    pub fn port_disable_paths(&self) -> Vec<PathBuf> {
        let mut seen = BTreeSet::new();
        self.devices
            .iter()
            .filter_map(|device| device.port_disable.clone())
            .filter(|path| seen.insert(path.clone()))
            .collect()
    }

    pub fn summary(&self) -> String {
        if !self.platform_supported {
            return "Linux-only check: /sys is not available on this host".to_owned();
        }
        let descriptors = self
            .devices
            .iter()
            .map(|device| format!("{}={:?}", device.sysfs_name, device.vendor_descriptor))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "quirks={}; missing={:?}; devices=[{}]; hidraw descriptors={}",
            self.quirks_parameter.as_deref().unwrap_or("<unreadable>"),
            self.missing_quirks(),
            descriptors,
            self.hidraw_descriptors
        )
    }
}

#[derive(Debug, Clone)]
struct HidrawDescriptor {
    usb_name: String,
    vendor_id: u16,
    product_id: u16,
    bytes: Vec<u8>,
}

/// Locations of the sysfs trees a scan reads. [`SysfsLayout::live`] is the
/// host; tests point it at a synthetic tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysfsLayout {
    pub quirks_parameter: PathBuf,
    /// `/sys/bus/usb/devices`: one entry per USB device and interface.
    pub usb_devices: PathBuf,
    /// `/sys/class/hidraw`: one entry per hidraw node.
    pub hidraw_class: PathBuf,
}

impl SysfsLayout {
    pub fn live() -> Self {
        Self {
            quirks_parameter: PathBuf::from(QUIRKS_PARAMETER),
            usb_devices: PathBuf::from(USB_DEVICES),
            hidraw_class: PathBuf::from(HIDRAW_CLASS),
        }
    }
}

/// Read quirks parameter, attached targets and their HID descriptors.
///
/// Live enumeration uses libudev; the plain sysfs walk ([`scan_sysfs`]) is
/// the fallback when udev is unavailable (for example in a minimal
/// container).
pub fn scan() -> UsbScan {
    if !cfg!(target_os = "linux") {
        return UsbScan {
            platform_supported: false,
            quirks_error: Some("USB enumeration quirks are a Linux kernel feature".to_owned()),
            ..UsbScan::default()
        };
    }
    #[cfg(target_os = "linux")]
    if let Ok(scan) = udev_scan() {
        return scan;
    }
    scan_sysfs(&SysfsLayout::live())
}

/// [`scan`] over an explicit sysfs layout, without udev.
pub fn scan_sysfs(layout: &SysfsLayout) -> UsbScan {
    let descriptors = read_hidraw_descriptors(&layout.hidraw_class);
    let devices = fs::read_dir(&layout.usb_devices)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            usb_device_at(&entry.path(), &name, &descriptors)
        })
        .collect();
    finish_scan(&layout.quirks_parameter, devices, descriptors.len())
}

fn finish_scan(
    quirks_path: &Path,
    mut devices: Vec<HecateUsbDevice>,
    hidraw_descriptors: usize,
) -> UsbScan {
    let (quirks_parameter, quirks_error) = match fs::read_to_string(quirks_path) {
        Ok(text) => (Some(text.trim().to_owned()), None),
        Err(error) => (None, Some(error.to_string())),
    };
    devices.sort_by(|left, right| {
        left.role
            .cmp(&right.role)
            .then_with(|| left.sysfs_name.cmp(&right.sysfs_name))
    });
    UsbScan {
        platform_supported: true,
        quirks_parameter,
        quirks_error,
        devices,
        hidraw_descriptors,
    }
}

/// Build the record of a HECATE USB device from its sysfs directory; `None`
/// for interfaces and other devices.
fn usb_device_at(
    path: &Path,
    name: &str,
    descriptors: &[HidrawDescriptor],
) -> Option<HecateUsbDevice> {
    // Interface entries are siblings named `<device>:<config>.<intf>`.
    if name.contains(':') || !is_usb_device_name(name) {
        return None;
    }
    let vendor_id = read_hex_u16(&path.join("idVendor")).filter(|vendor| *vendor == VENDOR_ID)?;
    let product_id = read_hex_u16(&path.join("idProduct"))?;
    let role = DeviceRole::from_product_id(product_id)?;
    let port = resolve_port(path);
    let port_disable = port
        .as_ref()
        .map(|port| port.join("disable"))
        .filter(|path| path.exists());
    let authorized = Some(path.join("authorized")).filter(|path| path.exists());
    Some(HecateUsbDevice {
        role,
        vendor_id,
        product_id,
        sysfs_name: name.to_owned(),
        busnum: read_dec_u32(&path.join("busnum")),
        devnum: read_dec_u32(&path.join("devnum")),
        product: read_trimmed(&path.join("product")),
        serial: read_trimmed(&path.join("serial")),
        port,
        port_disable,
        authorized,
        vendor_descriptor: descriptor_state_for(descriptors, name, vendor_id, product_id),
    })
}

/// Live enumeration through libudev: `usb_device` entries of vendor 35BB and
/// the hidraw nodes below them.
#[cfg(target_os = "linux")]
fn udev_scan() -> io::Result<UsbScan> {
    let descriptors = udev_hidraw_descriptors()?;
    let mut enumerator = udev::Enumerator::new()?;
    enumerator.match_subsystem("usb")?;
    enumerator.match_property("DEVTYPE", "usb_device")?;
    enumerator.match_attribute("idVendor", format!("{VENDOR_ID:04x}"))?;
    let devices = enumerator
        .scan_devices()?
        .filter_map(|device| {
            usb_device_at(device.syspath(), device.sysname().to_str()?, &descriptors)
        })
        .collect();
    Ok(finish_scan(
        Path::new(QUIRKS_PARAMETER),
        devices,
        descriptors.len(),
    ))
}

#[cfg(target_os = "linux")]
fn udev_hidraw_descriptors() -> io::Result<Vec<HidrawDescriptor>> {
    let mut enumerator = udev::Enumerator::new()?;
    enumerator.match_subsystem("hidraw")?;
    Ok(enumerator
        .scan_devices()?
        .filter_map(|node| {
            let hid = node.parent_with_subsystem("hid").ok().flatten()?;
            let id = hid.property_value("HID_ID")?.to_str()?;
            let (_bus, vendor_id, product_id) = parse_hid_id(&format!("HID_ID={id}"))?;
            let usb = node
                .parent_with_subsystem_devtype("usb", "usb_device")
                .ok()
                .flatten()?;
            Some(HidrawDescriptor {
                usb_name: usb.sysname().to_str()?.to_owned(),
                vendor_id,
                product_id,
                bytes: read_descriptor_file(hid.syspath())?,
            })
        })
        .collect())
}

fn read_hex_u16(path: &Path) -> Option<u16> {
    let text = fs::read_to_string(path).ok()?;
    parse_hex_u16(text.trim())
}

fn read_dec_u32(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    text.trim().parse().ok()
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// Resolve `/sys/bus/usb/devices/<name>/port` to the hub port directory.
pub fn resolve_port(device_dir: &Path) -> Option<PathBuf> {
    let port = device_dir.join("port");
    fs::canonicalize(port).ok()
}

/// Does this sysfs component name look like a USB device (`1-2`, `3-10.4`)?
pub fn is_usb_device_name(name: &str) -> bool {
    let Some((bus, ports)) = name.split_once('-') else {
        return false;
    };
    !bus.is_empty()
        && bus.bytes().all(|byte| byte.is_ascii_digit())
        && !ports.is_empty()
        && ports
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Extract the USB device component from a canonical sysfs path.
///
/// `/sys/devices/.../usb3/3-1/3-1:1.0/0003:048D:C977.0001` returns `3-1`.
pub fn usb_device_name_from_path(path: &Path) -> Option<String> {
    for component in path.components().rev() {
        let Some(part) = component.as_os_str().to_str() else {
            continue;
        };
        let base = part.split(':').next().unwrap_or(part);
        if is_usb_device_name(base) {
            return Some(base.to_owned());
        }
    }
    None
}

/// Parse `HID_ID=0003:000035BB:0000A220` from a HID device uevent.
pub fn parse_hid_id(uevent: &str) -> Option<(u16, u16, u16)> {
    for line in uevent.lines() {
        let Some(value) = line.trim().strip_prefix("HID_ID=") else {
            continue;
        };
        let mut parts = value.split(':');
        let bus = parse_hex_u32(parts.next()?)?.min(u32::from(u16::MAX)) as u16;
        let vendor_id = parse_hex_u32(parts.next()?)?.min(u32::from(u16::MAX)) as u16;
        let product_id = parse_hex_u32(parts.next()?)?.min(u32::from(u16::MAX)) as u16;
        if parts.next().is_some() {
            return None;
        }
        return Some((bus, vendor_id, product_id));
    }
    None
}

/// Is a supported vendor usage pair present in this descriptor?
pub fn has_vendor_usage(descriptor: &[u8]) -> bool {
    crate::hid::protocol::has_vendor_usage(descriptor)
}

pub fn vendor_descriptor_state(descriptor: &[u8]) -> VendorDescriptorState {
    if descriptor.is_empty() {
        VendorDescriptorState::Unreadable
    } else if has_vendor_usage(descriptor) {
        VendorDescriptorState::Present {
            length: descriptor.len(),
        }
    } else {
        VendorDescriptorState::Missing
    }
}

fn read_hidraw_descriptors(hidraw_class: &Path) -> Vec<HidrawDescriptor> {
    let Ok(entries) = fs::read_dir(hidraw_class) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let device_dir = entry.path().join("device");
            let bytes = read_descriptor_file(&device_dir)?;
            let uevent = fs::read_to_string(device_dir.join("uevent")).unwrap_or_default();
            let (_bus, vendor_id, product_id) = parse_hid_id(&uevent)?;
            let usb_name = fs::canonicalize(&device_dir)
                .ok()
                .and_then(|path| usb_device_name_from_path(&path))?;
            Some(HidrawDescriptor {
                usb_name,
                vendor_id,
                product_id,
                bytes,
            })
        })
        .collect()
}

fn read_descriptor_file(device_dir: &Path) -> Option<Vec<u8>> {
    fs::read(device_dir.join("report_descriptor"))
        .ok()
        .or_else(|| fs::read(device_dir.join("device/report_descriptor")).ok())
}

fn descriptor_state_for(
    descriptors: &[HidrawDescriptor],
    usb_name: &str,
    vendor_id: u16,
    product_id: u16,
) -> VendorDescriptorState {
    let matching: Vec<&HidrawDescriptor> = descriptors
        .iter()
        .filter(|descriptor| {
            descriptor.usb_name == usb_name
                && descriptor.vendor_id == vendor_id
                && descriptor.product_id == product_id
        })
        .collect();
    if matching.is_empty() {
        return VendorDescriptorState::Unreadable;
    }
    for descriptor in matching {
        if has_vendor_usage(&descriptor.bytes) {
            return VendorDescriptorState::Present {
                length: descriptor.bytes.len(),
            };
        }
    }
    VendorDescriptorState::Missing
}

// -------------------------------------------------------------------------
// Script generation and execution
// -------------------------------------------------------------------------

/// Quote one value for POSIX `sh`.
pub fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_./:,=@%+".contains(character))
    {
        return value.to_owned();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Shell commands that install the udev access rule, reload udev and apply
/// the rule to the already present `hidraw`, `scsi_generic` and `block`
/// nodes; `on_failure` runs when the rule cannot be written. Shared by the
/// dynamic fix and the persistent installer.
fn udev_rules_install_commands(on_failure: &str) -> String {
    format!(
        "if mkdir -p {udev_dir} && printf '%s\\n' {udev} > {udev_path}; then\n\
         \x20 udevadm control --reload-rules 2>/dev/null || true\n\
         \x20 udevadm trigger --subsystem-match=hidraw --subsystem-match=scsi_generic \
         --subsystem-match=block 2>/dev/null || true\n\
         \x20 udevadm settle 2>/dev/null || true\n\
         else\n\
         \x20 echo {failed} >&2\n\
         \x20 {on_failure}\n\
         fi\n",
        udev_dir = shell_quote("/etc/udev/rules.d"),
        udev = shell_quote(udev_rules()),
        udev_path = shell_quote(UDEV_RULE_PATH),
        failed = shell_quote(&format!("failed to install {UDEV_RULE_PATH}")),
    )
}

/// Build the privileged recipe: install the udev access rule (so `hidraw`,
/// UBOOT `scsi_generic` and `block` nodes become accessible), write the merged
/// quirk parameter, then cycle each unique hub port. `port/disable` is
/// preferred; `authorized 0 -> 1` is the fallback. An empty device list is
/// valid: the parameter still governs future enumerations, for example the
/// dongle that reboots out of UBOOT after flashing.
pub fn build_apply_script(quirks: &str, devices: &[HecateUsbDevice]) -> String {
    // A failed rule installation must not skip the quirk, but it still fails
    // the recipe so the caller does not report access as granted.
    let mut script = format!(
        "set -u\nrules_status=0\n{udev}",
        udev = udev_rules_install_commands("rules_status=3"),
    );
    script.push_str(&format!(
        "if [ ! -e {parameter} ]; then\n  echo 'usbcore.quirks parameter is absent; use usbcore.quirks=35bb:a220:r,35bb:a21f:r on the kernel command line' >&2\n  exit 2\nfi\n",
        parameter = shell_quote(QUIRKS_PARAMETER),
    ));
    script.push_str(&format!(
        "printf '%s\\n' {quirks} > {parameter}\n",
        quirks = shell_quote(quirks),
        parameter = shell_quote(QUIRKS_PARAMETER),
    ));

    let mut seen = BTreeSet::new();
    for device in devices {
        let Some(port_disable) = &device.port_disable else {
            if let Some(authorized) = &device.authorized {
                let key = format!("authorized:{}", authorized.display());
                if seen.insert(key) {
                    push_authorized_cycle(&mut script, authorized);
                }
            } else {
                script.push_str(&format!(
                    "echo {message} >&2\n",
                    message = shell_quote(&format!(
                        "no port disable or authorized path for {}",
                        device.sysfs_name
                    )),
                ));
            }
            continue;
        };
        if !seen.insert(format!("port:{}", port_disable.display())) {
            continue;
        }
        script.push_str(&format!(
            "if [ -w {port} ]; then\n  echo 1 > {port} || echo {failed_disable} >&2\n  sleep 1\n  echo 0 > {port} || echo {failed_enable} >&2\n",
            port = shell_quote(&port_disable.display().to_string()),
            failed_disable = shell_quote(&format!(
                "failed to disable {}",
                port_disable.display()
            )),
            failed_enable = shell_quote(&format!(
                "failed to re-enable {}",
                port_disable.display()
            )),
        ));
        match &device.authorized {
            Some(authorized) => {
                script.push_str(&format!(
                    "else\n  if [ -w {authorized} ]; then\n    echo 0 > {authorized} || echo {failed_disable} >&2\n    sleep 1\n    echo 1 > {authorized} || echo {failed_enable} >&2\n  else\n    echo {missing} >&2\n  fi\nfi\n",
                    authorized = shell_quote(&authorized.display().to_string()),
                    failed_disable = shell_quote(&format!(
                        "failed to deauthorize {}",
                        authorized.display()
                    )),
                    failed_enable = shell_quote(&format!(
                        "failed to reauthorize {}",
                        authorized.display()
                    )),
                    missing = shell_quote(&format!(
                        "no writable port disable or authorized path for {}",
                        device.sysfs_name
                    )),
                ));
            }
            None => {
                script.push_str(&format!(
                    "else\n  echo {missing} >&2\nfi\n",
                    missing =
                        shell_quote(&format!("no authorized fallback for {}", device.sysfs_name)),
                ));
            }
        }
    }
    script.push_str("exit \"$rules_status\"\n");
    script
}

fn push_authorized_cycle(script: &mut String, authorized: &Path) {
    script.push_str(&format!(
        "if [ -w {authorized} ]; then\n  echo 0 > {authorized} || echo {failed_disable} >&2\n  sleep 1\n  echo 1 > {authorized} || echo {failed_enable} >&2\nelse\n  echo {missing} >&2\nfi\n",
        authorized = shell_quote(&authorized.display().to_string()),
        failed_disable = shell_quote(&format!("failed to deauthorize {}", authorized.display())),
        failed_enable = shell_quote(&format!("failed to reauthorize {}", authorized.display())),
        missing = shell_quote(&format!("{} is not writable", authorized.display())),
    ));
}

/// Error while inspecting or changing the Linux USB setup.
#[derive(Debug, thiserror::Error)]
pub enum QuirkError {
    #[error("USB enumeration quirks are a Linux kernel feature")]
    UnsupportedPlatform,
    #[error("pkexec is unavailable; run the generated shell recipe as root")]
    ElevationUnavailable,
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{program} failed with {code:?}: {}", .stderr.trim())]
    CommandFailed {
        program: &'static str,
        code: Option<i32>,
        stderr: String,
    },
}

struct ShellOutput {
    success: bool,
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run_shell(script: &str, elevate: bool) -> Result<ShellOutput, QuirkError> {
    let mut command = if elevate {
        let mut command = Command::new("pkexec");
        command.arg("sh").arg("-c").arg(script);
        command
    } else {
        let mut command = Command::new("sh");
        command.arg("-c").arg(script);
        command
    };
    let output = command.output().map_err(|error| {
        if elevate && error.kind() == io::ErrorKind::NotFound {
            QuirkError::ElevationUnavailable
        } else {
            QuirkError::Io(error)
        }
    })?;
    Ok(ShellOutput {
        success: output.status.success(),
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// `true` when the effective uid is root, without a `libc` dependency.
fn is_root() -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata("/proc/self")
            .map(|metadata| metadata.uid() == 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Result of a dynamic quirk application and port cycle.
#[derive(Debug, Clone)]
pub struct ApplyReport {
    pub quirks_before: String,
    pub quirks_merged: String,
    pub script: String,
    pub elevated: bool,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub devices_before: Vec<HecateUsbDevice>,
    pub rescan: UsbScan,
    pub notes: Vec<&'static str>,
}

impl ApplyReport {
    /// Every `35bb:*` device attached after the reset exposes its vendor
    /// descriptor; vacuously `true` when none is attached.
    pub fn descriptors_restored(&self) -> bool {
        self.rescan.attached_descriptors_present()
    }
}

/// Install the udev access rule, apply `usbcore.quirks=...:r` now and
/// power-cycle every attached target port (none is required).
///
/// When not root this runs `pkexec sh -c <recipe>`. The recipe installs and
/// triggers the udev rule, writes the merged quirk parameter, then for each
/// unique device prefers the hub port's
/// `disable` file (`1` -> sleep 1 s -> `0`) and falls back to
/// `authorized` (`0` -> sleep 1 s -> `1`). A rescan follows the re-enumeration.
pub fn apply_dynamic_quirk_and_reset_ports() -> Result<ApplyReport, QuirkError> {
    if !cfg!(target_os = "linux") {
        return Err(QuirkError::UnsupportedPlatform);
    }
    let before = scan();
    let quirks_before = before.quirks_parameter.clone().unwrap_or_default();
    let quirks_merged = quirks_with_flag(&quirks_before, &TARGETS);
    let script = build_apply_script(&quirks_merged, &before.devices);
    let elevated = !is_root();
    let output = run_shell(&script, elevated)?;
    if !output.success {
        return Err(QuirkError::CommandFailed {
            program: if elevated { "pkexec" } else { "sh" },
            code: output.code,
            stderr: output.stderr,
        });
    }
    // Allow the hubs to finish re-enumeration before inspecting descriptors.
    std::thread::sleep(Duration::from_secs(1));
    let rescan = scan();
    let mut notes = vec![
        "The quirk parameter only affects enumerations after the port cycle.",
        "Verify that each device now exposes the 39-byte vendor descriptor (06 01 FF 09 01).",
        "A successful port cycle still does not prove a wireless link; query the dongle link flag.",
    ];
    if before
        .devices
        .iter()
        .any(|device| device.port_disable.is_none())
    {
        notes.push(
            "At least one device lacked a writable hub port disable path; the authorized fallback \
             rebinds cached descriptors and may not restore host_type.",
        );
    }
    Ok(ApplyReport {
        quirks_before,
        quirks_merged,
        script,
        elevated,
        success: output.success,
        stdout: output.stdout,
        stderr: output.stderr,
        devices_before: before.devices,
        rescan,
        notes,
    })
}

// -------------------------------------------------------------------------
// Persistent setup
// -------------------------------------------------------------------------

/// Recommended persistent configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupRecommendation {
    pub kind: SetupKind,
    pub path: &'static str,
    pub contents: String,
    pub purpose: &'static str,
    pub requires_root: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupKind {
    KernelCmdline,
    ModprobeConf,
    UdevRules,
}

/// Whether the running kernel has `usbcore` built in (`Some(true)`, only the
/// kernel command line applies) or as a loadable module (`Some(false)`, the
/// modprobe file applies); `None` when unknown. Only loadable modules expose
/// `/sys/module/<name>/initstate`.
pub fn usbcore_builtin() -> Option<bool> {
    let module = Path::new("/sys/module/usbcore");
    (cfg!(target_os = "linux") && module.is_dir()).then(|| !module.join("initstate").exists())
}

/// Kernel command-line option, for a built-in `usbcore`.
pub fn kernel_cmdline_option() -> &'static str {
    KERNEL_CMDLINE_OPTION
}

/// `/etc/modprobe.d/hecate-g3.conf` contents.
pub fn modprobe_conf() -> &'static str {
    "# HECATE G3 Wireless: request 255 bytes for the first configuration descriptor read.\n\
     # Only used when usbcore is a loadable module; otherwise use the kernel command line.\n\
     options usbcore quirks=35bb:a220:r,35bb:a21f:r\n"
}

/// `/etc/udev/rules.d/70-hecate-g3.rules` contents: the tracked rules file.
pub fn udev_rules() -> &'static str {
    include_str!("../70-hecate-g3.rules")
}

/// All persistent recommendations, including an explanation of when each
/// applies. Nothing is written until [`install_persistent`] is called.
pub fn persistent_setup_recommendations() -> Vec<SetupRecommendation> {
    vec![
        SetupRecommendation {
            kind: SetupKind::KernelCmdline,
            path: "/etc/default/grub (GRUB_CMDLINE_LINUX_DEFAULT)",
            contents: KERNEL_CMDLINE_OPTION.to_owned(),
            purpose: "Make every boot enumerate with 18 / 255 descriptor reads. Required when \
                      usbcore is built in; run grub-mkconfig afterwards.",
            requires_root: true,
        },
        SetupRecommendation {
            kind: SetupKind::ModprobeConf,
            path: MODPROBE_CONF_PATH,
            contents: modprobe_conf().to_owned(),
            purpose: "Load-time equivalent when usbcore is a module. Reboot or reload the \
                      module; the parameter still only affects new enumerations.",
            requires_root: true,
        },
        SetupRecommendation {
            kind: SetupKind::UdevRules,
            path: UDEV_RULE_PATH,
            contents: udev_rules().to_owned(),
            purpose: "Grant the active session access to the two vendor HID collections and \
                      the UBOOT (4C4A:3442) storage nodes used for firmware updates.",
            requires_root: true,
        },
    ]
}

/// Shell recipe that installs the modprobe and udev files and reloads udev.
pub fn installation_script() -> String {
    format!(
        "set -eu\n\
         mkdir -p {modprobe_dir}\n\
         printf '%s\\n' {modprobe} > {modprobe_path}\n\
         {udev}",
        modprobe_dir = shell_quote("/etc/modprobe.d"),
        modprobe = shell_quote(modprobe_conf()),
        modprobe_path = shell_quote(MODPROBE_CONF_PATH),
        udev = udev_rules_install_commands("exit 3"),
    )
}

/// Result of [`install_persistent`].
#[derive(Debug, Clone)]
pub struct InstallReport {
    pub script: String,
    pub elevated: bool,
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub files: Vec<&'static str>,
    pub notes: Vec<&'static str>,
}

/// Install the modprobe and udev files, elevating through `pkexec` when needed.
///
/// The kernel command line is never edited automatically: firmware/bootloader
/// configuration is host-specific and must be reviewed by the user.
pub fn install_persistent() -> Result<InstallReport, QuirkError> {
    if !cfg!(target_os = "linux") {
        return Err(QuirkError::UnsupportedPlatform);
    }
    let script = installation_script();
    let elevated = !is_root();
    let output = run_shell(&script, elevated)?;
    if !output.success {
        return Err(QuirkError::CommandFailed {
            program: if elevated { "pkexec" } else { "sh" },
            code: output.code,
            stderr: output.stderr,
        });
    }
    Ok(InstallReport {
        script,
        elevated,
        success: true,
        stdout: output.stdout,
        stderr: output.stderr,
        files: vec![MODPROBE_CONF_PATH, UDEV_RULE_PATH],
        notes: vec![
            "The kernel command line was not modified; add usbcore.quirks=... manually when usbcore is built in.",
            "The quirk only takes effect for enumerations after the next boot or module reload.",
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_vendor_usage_is_recognized() {
        assert!(has_vendor_usage(&[0x06, 0x02, 0xFF, 0x09, 0x02]));
        assert!(has_vendor_usage(&[0x06, 0x01, 0xFF, 0x09, 0x01]));
        assert!(!has_vendor_usage(&[0x06, 0x02, 0xFF, 0x09, 0x01]));
    }

    fn sample_device(
        sysfs_name: &str,
        port: Option<&str>,
        authorized: Option<&str>,
    ) -> HecateUsbDevice {
        HecateUsbDevice {
            role: DeviceRole::Dongle,
            vendor_id: VENDOR_ID,
            product_id: DONGLE_PRODUCT_ID,
            sysfs_name: sysfs_name.to_owned(),
            busnum: Some(3),
            devnum: Some(4),
            product: Some("HECATE G3 Wireless".to_owned()),
            serial: Some("serial".to_owned()),
            port: port.map(PathBuf::from),
            port_disable: port.map(|path| PathBuf::from(format!("{path}/disable"))),
            authorized: authorized.map(PathBuf::from),
            vendor_descriptor: VendorDescriptorState::Present { length: 39 },
        }
    }

    fn vendor_descriptor() -> Vec<u8> {
        let mut descriptor = vec![
            0x06, 0x01, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x02, 0x09, 0x03, 0x15, 0x00, 0x26,
            0xFF, 0x00, 0x75, 0x08, 0x95, 0x3F, 0x81, 0x00, 0x09, 0x04, 0x15, 0x00, 0x26, 0xFF,
            0x00, 0x75, 0x08, 0x95, 0x3F, 0x91, 0x00, 0xC0,
        ];
        descriptor.resize(VENDOR_DESCRIPTOR_LEN, 0x00);
        descriptor
    }

    #[test]
    fn quirks_parameter_parses_entries() {
        let specs = parse_quirks_parameter("35bb:a220:r, 35bb:a21f ,1d6b:0002:l\n");
        assert_eq!(specs.len(), 3);
        assert_eq!(specs[0].id(), (0x35BB, 0xA220));
        assert!(specs[0].has_flag('r'));
        assert_eq!(specs[1].id(), (0x35BB, 0xA21F));
        assert!(specs[1].flags.is_empty());
        assert!(specs[2].has_flag('l'));
        assert_eq!(parse_quirks_parameter("garbage,35bb:a220").len(), 1);
    }

    #[test]
    fn quirk_flags_union_duplicates() {
        let text = "35bb:a220:l,35bb:a220:i";
        assert_eq!(quirk_flags(text, 0x35BB, 0xA220).as_deref(), Some("li"));
        assert!(!has_quirk_flag(text, 0x35BB, 0xA220, 'r'));
        assert_eq!(quirk_flags(text, 0x35BB, 0xA21F), None);
    }

    #[test]
    fn merge_adds_r_and_preserves_other_entries() {
        let merged = quirks_with_flag("1d6b:0002:l,35bb:a220:i", &TARGETS);
        assert_eq!(merged, "1d6b:0002:l,35bb:a220:ir,35bb:a21f:r");
        // Idempotent.
        assert_eq!(quirks_with_flag(&merged, &TARGETS), merged);
        // Empty parameter.
        assert_eq!(quirks_with_flag("", &TARGETS), "35bb:a220:r,35bb:a21f:r");
    }

    #[test]
    fn hid_id_and_sysfs_paths_map_to_usb_devices() {
        let uevent = "DRIVER=hid-generic\nHID_ID=0003:000035BB:0000A220\nHID_NAME=HECATE\n";
        assert_eq!(parse_hid_id(uevent), Some((3, 0x35BB, 0xA220)));
        assert_eq!(parse_hid_id("HID_ID=0003:0000048D\n"), None);

        let path = Path::new(
            "/sys/devices/pci0000:00/0000:00:14.0/usb3/3-10/3-10:1.3/0003:35BB:A220.0004",
        );
        assert_eq!(usb_device_name_from_path(path).as_deref(), Some("3-10"));
        // Nested hubs resolve to the leaf USB device.
        for nested in [
            "/sys/devices/pci/usb1/1-2/1-2.3/1-2.3.4/1-2.3.4:1.3/0003:35BB:A21F.0001",
            "/sys/devices/pci/usb1/1-2/1-2.3/1-2.3.4",
        ] {
            assert_eq!(
                usb_device_name_from_path(Path::new(nested)).as_deref(),
                Some("1-2.3.4")
            );
        }
        assert_eq!(
            usb_device_name_from_path(Path::new("/sys/devices/usb3/3-0:1.0")).as_deref(),
            Some("3-0")
        );
        assert_eq!(
            usb_device_name_from_path(Path::new("/sys/class/hidraw/hidraw0")),
            None
        );
        assert!(is_usb_device_name("1-2"));
        assert!(is_usb_device_name("3-10.4"));
        assert!(!is_usb_device_name("usb3"));
        assert!(!is_usb_device_name("1-"));
        assert!(!is_usb_device_name("1-2:1.0"));
    }

    #[test]
    fn descriptor_state_distinguishes_present_missing_unreadable() {
        let descriptor = vendor_descriptor();
        assert_eq!(descriptor.len(), VENDOR_DESCRIPTOR_LEN);
        let state = vendor_descriptor_state(&descriptor);
        assert_eq!(state, VendorDescriptorState::Present { length: 39 });
        assert!(state.is_present());
        assert!(state.matches_expected_length());

        let consumer = [
            0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x01, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01,
            0x95, 0x03, 0x09, 0xB5, 0x09, 0xB6, 0x09, 0xB7, 0x81, 0x02, 0xC0,
        ];
        assert_eq!(
            vendor_descriptor_state(&consumer),
            VendorDescriptorState::Missing
        );
        assert_eq!(
            vendor_descriptor_state(&[]),
            VendorDescriptorState::Unreadable
        );
    }

    #[test]
    fn shell_quote_handles_spaces_and_quotes() {
        assert_eq!(
            shell_quote("/sys/bus/usb/devices/3-1/port/disable"),
            "/sys/bus/usb/devices/3-1/port/disable"
        );
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn apply_script_writes_quirks_and_cycles_each_unique_port() {
        let devices = vec![
            sample_device(
                "3-1",
                Some("/sys/devices/usb3-port1"),
                Some("/sys/bus/usb/devices/3-1/authorized"),
            ),
            sample_device("3-1", Some("/sys/devices/usb3-port1"), None),
            sample_device(
                "3-2",
                Some("/sys/devices/usb3-port2"),
                Some("/sys/bus/usb/devices/3-2/authorized"),
            ),
        ];
        let script = build_apply_script("35bb:a220:r,35bb:a21f:r", &devices);
        assert!(script.contains("printf '%s\\n' 35bb:a220:r,35bb:a21f:r"));
        assert!(script.contains("echo 1 > /sys/devices/usb3-port1/disable"));
        assert!(script.contains("echo 0 > /sys/devices/usb3-port1/disable"));
        assert!(script.contains("echo 1 > /sys/devices/usb3-port2/disable"));
        assert_eq!(
            script
                .matches("echo 1 > /sys/devices/usb3-port1/disable")
                .count(),
            1,
            "the duplicate device must not cycle the same port twice"
        );
        assert!(script.contains("sleep 1"));
        assert!(script.contains("/sys/bus/usb/devices/3-2/authorized"));
    }

    #[test]
    fn apply_script_uses_authorized_fallback_without_port_disable() {
        let device = sample_device("3-4", None, Some("/sys/bus/usb/devices/3-4/authorized"));
        let script = build_apply_script("35bb:a220:r,35bb:a21f:r", &[device]);
        assert!(script.contains("echo 0 > /sys/bus/usb/devices/3-4/authorized"));
        assert!(script.contains("echo 1 > /sys/bus/usb/devices/3-4/authorized"));
        assert!(!script.contains("/disable"));
    }

    #[test]
    fn apply_script_installs_access_rules_without_attached_devices() {
        let script = build_apply_script("35bb:a220:r,35bb:a21f:r", &[]);
        let rules = script
            .find("> /etc/udev/rules.d/70-hecate-g3.rules")
            .expect("rule install");
        let quirk = script
            .find("> /sys/module/usbcore/parameters/quirks")
            .expect("quirk write");
        assert!(
            rules < quirk,
            "udev access is fixed even without the parameter"
        );
        for command in [
            "mkdir -p /etc/udev/rules.d",
            "udevadm control --reload-rules",
            "udevadm trigger --subsystem-match=hidraw --subsystem-match=scsi_generic \
             --subsystem-match=block",
            "udevadm settle",
            "4c4a",
        ] {
            assert!(script.contains(command), "{command}");
        }
        assert!(!script.contains("/disable") && !script.contains("/authorized"));
        assert!(script.ends_with("exit \"$rules_status\"\n"));
    }

    #[test]
    fn installation_script_shares_the_rule_install_and_aborts_on_failure() {
        let script = installation_script();
        assert!(script.starts_with("set -eu\n"));
        assert!(script.contains("> /etc/modprobe.d/hecate-g3.conf"));
        assert!(script.contains("> /etc/udev/rules.d/70-hecate-g3.rules"));
        assert!(script.contains("udevadm settle"));
        assert!(script.contains("  exit 3\n"));
    }

    #[cfg(unix)]
    #[test]
    fn generated_recipes_are_valid_sh() {
        let device = sample_device("3-4", None, Some("/sys/bus/usb/devices/3-4/authorized"));
        for script in [
            build_apply_script("35bb:a220:r,35bb:a21f:r", &[]),
            build_apply_script("35bb:a220:r,35bb:a21f:r", &[device]),
            installation_script(),
        ] {
            let status = Command::new("sh")
                .arg("-n")
                .arg("-c")
                .arg(&script)
                .status()
                .unwrap();
            assert!(status.success(), "{script}");
        }
    }

    /// A synthetic sysfs tree: one dongle behind a hub with its vendor
    /// hidraw node, plus an unrelated device.
    #[cfg(unix)]
    #[test]
    fn sysfs_fallback_scans_a_synthetic_tree() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("hecate-sysfs-tree-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let device = root.join("devices/usb3/3-1/3-1.4");
        let interface = device.join("3-1.4:1.3/0003:35BB:A220.0004");
        fs::create_dir_all(&interface).unwrap();
        for (file, text) in [
            ("idVendor", "35bb\n"),
            ("idProduct", "a220\n"),
            ("busnum", "3\n"),
            ("devnum", "12\n"),
            ("product", "HECATE G3 Wireless\n"),
            ("authorized", "1\n"),
        ] {
            fs::write(device.join(file), text).unwrap();
        }
        fs::write(interface.join("report_descriptor"), vendor_descriptor()).unwrap();
        fs::write(interface.join("uevent"), "HID_ID=0003:000035BB:0000A220\n").unwrap();
        let other = root.join("devices/usb1/1-2");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("idVendor"), "046d\n").unwrap();
        fs::write(other.join("idProduct"), "c52b\n").unwrap();

        let bus = root.join("bus/usb/devices");
        let class = root.join("class/hidraw/hidraw4");
        fs::create_dir_all(&bus).unwrap();
        fs::create_dir_all(&class).unwrap();
        symlink(&device, bus.join("3-1.4")).unwrap();
        symlink(device.join("3-1.4:1.3"), bus.join("3-1.4:1.3")).unwrap();
        symlink(&other, bus.join("1-2")).unwrap();
        symlink(&interface, class.join("device")).unwrap();
        fs::write(root.join("quirks"), "35bb:a220:r\n").unwrap();

        let scan = scan_sysfs(&SysfsLayout {
            quirks_parameter: root.join("quirks"),
            usb_devices: bus,
            hidraw_class: root.join("class/hidraw"),
        });
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(scan.quirks_parameter.as_deref(), Some("35bb:a220:r"));
        assert_eq!(scan.hidraw_descriptors, 1);
        assert_eq!(scan.devices.len(), 1, "{scan:?}");
        let dongle = &scan.devices[0];
        assert_eq!(dongle.role, DeviceRole::Dongle);
        assert_eq!(dongle.sysfs_name, "3-1.4");
        // busnum/devnum are decimal, unlike the hex idVendor/idProduct.
        assert_eq!((dongle.busnum, dongle.devnum), (Some(3), Some(12)));
        assert_eq!(
            dongle.vendor_descriptor,
            VendorDescriptorState::Present { length: 39 }
        );
        assert!(dongle.authorized.is_some());
        assert!(scan.attached_descriptors_present());
        assert_eq!(scan.missing_quirks(), vec![(0x35BB, 0xA21F)]);
    }
}
