//! HECATE G3 Wireless controller entry point.
//!
//! Without action flags the Slint window starts. The flags below run headless
//! diagnostics through the same discovery and inspection code as the GUI;
//! their reports render the same typed values in the system language.
//! Usage text and argument errors are English.

use std::process::ExitCode;
use std::time::Duration;

use hecate_g3wireless_controller::controller::{self, DiscoverySnapshot};
use hecate_g3wireless_controller::i18n::{self, Localize};
use hecate_g3wireless_controller::linux_quirk;
use hecate_g3wireless_controller::state::{
    DeviceKind, FirmwareSource, FirmwareTarget, PLACEHOLDER,
};
use hecate_g3wireless_controller::AppWindow;
use i18n_embed::fluent::FluentLanguageLoader;
use i18n_embed_fl::fl;
use slint::ComponentHandle;

const USAGE: &str = "\
HECATE G3 Wireless controller (USB headset, 2.4G dongle, Bluetooth, Jieli UBOOT)

Usage: hecate-g3wireless-controller [OPTION]

Without options the graphical controller starts.

Options:
  --status, --list-devices   List every attached USB headset (35BB:A21F), USB dongle
                             (35BB:A220), paired Bluetooth peer and UBOOT target (4C4A:3442)
  --ble-scan <seconds>       With --status: also scan BLE advertisers (Linux)
  --inspect-ufw <source>     Inspect a UFW package offline; <source> is a path,
                             bundled-headset or bundled-dongle
  --quirk-status             Show the Linux usbcore quirk and vendor descriptor state
  -h, --help                 Show this help
";

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliAction {
    Gui,
    Help,
    Status { ble_scan: Option<Duration> },
    InspectUfw(FirmwareSource),
    QuirkStatus,
}

fn parse_source(value: &str) -> FirmwareSource {
    match value {
        "bundled-headset" => FirmwareSource::Bundled(FirmwareTarget::Headset),
        "bundled-dongle" => FirmwareSource::Bundled(FirmwareTarget::Dongle),
        path => FirmwareSource::Custom(path.into()),
    }
}

fn parse_cli(args: &[String]) -> Result<CliAction, String> {
    let mut action = CliAction::Gui;
    let mut ble_scan = None;
    let mut iter = args.iter();
    let set = |next: CliAction, current: &mut CliAction| {
        if *current != CliAction::Gui {
            return Err("only one action flag may be given".to_owned());
        }
        *current = next;
        Ok(())
    };
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => set(CliAction::Help, &mut action)?,
            "--status" | "--list-devices" => {
                set(CliAction::Status { ble_scan: None }, &mut action)?
            }
            "--quirk-status" => set(CliAction::QuirkStatus, &mut action)?,
            "--inspect-ufw" => {
                let value = iter
                    .next()
                    .ok_or("--inspect-ufw needs a path, bundled-headset or bundled-dongle")?;
                set(CliAction::InspectUfw(parse_source(value)), &mut action)?;
            }
            "--ble-scan" => {
                let value = iter.next().ok_or("--ble-scan needs a number of seconds")?;
                let seconds: u64 = value
                    .parse()
                    .map_err(|_| format!("invalid --ble-scan value {value:?}"))?;
                ble_scan = Some(Duration::from_secs(seconds.clamp(1, 60)));
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    match (&mut action, ble_scan) {
        (CliAction::Status { ble_scan: slot }, scan) => *slot = scan,
        (_, Some(_)) => return Err("--ble-scan is only valid with --status".to_owned()),
        _ => {}
    }
    Ok(action)
}

fn print_status(l: &FluentLanguageLoader, snapshot: &DiscoverySnapshot) {
    println!(
        "{}",
        fl!(l, "cli-device-count", count = snapshot.devices.len())
    );
    for (index, device) in snapshot.devices.iter().enumerate() {
        println!(
            "  [{}] {:<14} {:<10} {:<22} {} ({}; {})",
            index + 1,
            device.kind.localize(l),
            device.sub_tag,
            device.identity.as_deref().unwrap_or(PLACEHOLDER),
            i18n::device_name(l, device),
            device.status.localize(l),
            fl!(
                l,
                "cli-battery",
                battery = i18n::battery_text(l, device.battery_percent)
            ),
        );
        if matches!(
            device.kind,
            DeviceKind::UsbHeadset | DeviceKind::UsbDongle
        ) && !device.descriptor_ok
        {
            println!("      {}", fl!(l, "cli-descriptor-unverified"));
        }
    }
    for error in &snapshot.errors {
        println!("  {}", fl!(l, "cli-warning", message = error.localize(l)));
    }
}

fn inspect_ufw(l: &FluentLanguageLoader, source: &FirmwareSource) -> Result<(), String> {
    let inspection = controller::inspect_firmware_details(source)?;
    let metadata = controller::summarize_inspection(&inspection);
    let field = |label: String, value: String| println!("  {label}: {value}");
    println!("{}", source.localize(l));
    field(fl!(l, "cli-ufw-valid"), metadata.valid().to_string());
    field(fl!(l, "cli-ufw-chip"), i18n::ufw_chip_text(l, &metadata));
    field(
        fl!(l, "cli-ufw-size"),
        i18n::firmware_size_text(l, metadata.payload_bytes),
    );
    field(
        fl!(l, "cli-ufw-images"),
        i18n::ufw_variants_text(l, &metadata),
    );
    field(
        fl!(l, "cli-ufw-integrity"),
        i18n::ufw_integrity_text(l, &metadata),
    );
    field(
        fl!(l, "cli-ufw-loaders"),
        i18n::ufw_loaders_text(l, &metadata),
    );
    println!("  {}:", fl!(l, "cli-ufw-entries"));
    for entry in &inspection.entries {
        println!(
            "    {:<24} type {:#06x} offset {:#010x} size {:>8}  {}",
            entry.entry.name,
            entry.entry.entry_type,
            entry.entry.offset,
            entry.entry.size,
            entry.integrity
        );
    }
    if metadata.valid() {
        Ok(())
    } else {
        Err("package did not pass preparation".to_owned())
    }
}

fn quirk_status() -> bool {
    let scan = linux_quirk::scan();
    println!("{}", scan.summary());
    for device in &scan.devices {
        println!(
            "  {} port={} descriptor={:?}",
            device.label(),
            device
                .port
                .as_ref()
                .map_or("—".to_owned(), |p| p.display().to_string()),
            device.vendor_descriptor
        );
    }
    if scan.platform_supported {
        println!("persistent recommendations:");
        for recommendation in linux_quirk::persistent_setup_recommendations() {
            println!("  {}: {}", recommendation.path, recommendation.purpose);
        }
    }
    !scan.platform_supported
        || (scan.all_quirks_present()
            && scan
                .devices
                .iter()
                .all(|d| d.vendor_descriptor.is_present()))
}

fn run_gui() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    let _controller = controller::install(&ui);
    ui.run()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let action = match parse_cli(&args) {
        Ok(action) => action,
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match action {
        CliAction::Help => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        CliAction::Status { ble_scan } => {
            print_status(
                i18n::loader(i18n::system_locale()),
                &controller::discover_all(ble_scan),
            );
            ExitCode::SUCCESS
        }
        CliAction::InspectUfw(source) => {
            match inspect_ufw(i18n::loader(i18n::system_locale()), &source) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        CliAction::QuirkStatus => {
            if quirk_status() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        CliAction::Gui => match run_gui() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("error: {error}");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cli_parses_actions() {
        assert_eq!(parse_cli(&[]), Ok(CliAction::Gui));
        assert_eq!(
            parse_cli(&args(&["--list-devices"])),
            Ok(CliAction::Status { ble_scan: None })
        );
        assert_eq!(
            parse_cli(&args(&["--status", "--ble-scan", "3"])),
            Ok(CliAction::Status {
                ble_scan: Some(Duration::from_secs(3))
            })
        );
        assert_eq!(
            parse_cli(&args(&["--inspect-ufw", "bundled-dongle"])),
            Ok(CliAction::InspectUfw(FirmwareSource::Bundled(
                FirmwareTarget::Dongle
            )))
        );
        assert_eq!(
            parse_cli(&args(&["--inspect-ufw", "/tmp/a.ufw"])),
            Ok(CliAction::InspectUfw(FirmwareSource::Custom(
                "/tmp/a.ufw".into()
            )))
        );
        assert!(parse_cli(&args(&["--inspect-ufw"])).is_err());
        assert!(parse_cli(&args(&["--status", "--quirk-status"])).is_err());
        assert!(parse_cli(&args(&["--ble-scan", "2"])).is_err());
        assert!(parse_cli(&args(&["--bogus"])).is_err());
    }
}
