//! `jieli-flasher` command line: `list`, `inspect` and `flash`, with JSON on
//! stdout and progress/errors on stderr. Targets are selected only by an
//! explicit `--device`; USB IDs, model names and serials never select a family.
use clap::{Args, Parser, Subcommand, ValueEnum};
use jieli_flasher::{
    loaders,
    plan::{flash_package, FlashOptions, FlashPhase, FlashReport},
    scsi::{self, InquirySource, NativeScsiTransport, StorageListing},
    ufw::{
        self, EntryInspection, Footer, ImageSelection, LayoutOptions, PreparationOptions,
        ProductIdentity, UfwInspection, VariantInspection, MAX_IMAGE_SIZE,
    },
};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

/// Jieli new-UFW inspector and UBOOT1.00 SCSI flasher. Prints JSON on stdout;
/// progress and errors go to stderr.
#[derive(Debug, Parser)]
#[command(name = "jieli-flasher", version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List USB storage targets with standard INQUIRY (no loader upload)
    List(ListArgs),
    /// Validate and describe a UFW package without a device
    Inspect(InspectArgs),
    /// Inspect a UBOOT1.00 target, select its image, and program it
    Flash(FlashArgs),
}

#[derive(Debug, Args)]
struct ListArgs {
    /// Query only these nodes (repeatable); default scans every USB-backed SCSI device
    #[arg(long = "device", value_name = "DEVICE")]
    devices: Vec<PathBuf>,
}

#[derive(Debug, Args)]
struct InspectArgs {
    /// UFW package to describe
    #[arg(value_name = "PACKAGE.ufw")]
    package: PathBuf,
}

#[derive(Debug, Args)]
#[command(args_override_self = true)]
struct FlashArgs {
    /// Linux /dev/sgN or /dev/sdX; Windows PhysicalDriveN, a drive letter or a \\.\ path
    #[arg(long, value_name = "DEVICE")]
    device: String,
    /// Full-image UFW package
    #[arg(long, value_name = "PACKAGE.ufw")]
    ufw: PathBuf,
    /// Base directory for a relative --ufw path
    #[arg(long, value_name = "DIR", default_value = ".")]
    root: PathBuf,
    /// Require this loader-reported vendor ID (1-4 hex digits, optional 0x)
    #[arg(long, value_name = "HEX", value_parser = parse_hex_id)]
    vid: Option<u16>,
    /// Require this loader-reported product ID (1-4 hex digits, optional 0x)
    #[arg(long, value_name = "HEX", value_parser = parse_hex_id)]
    pid: Option<u16>,
    /// Upload/execute RAM and plan, but never erase, write or reset
    #[arg(long, value_name = "BOOL", num_args = 0..=1, require_equals = true,
          default_value = "false", default_missing_value = "true", value_parser = parse_switch)]
    inspect_only: bool,
    /// Erase to the FC0A-derived NOR capacity (destroys data beyond the image)
    #[arg(long, value_name = "BOOL", num_args = 0..=1, require_equals = true,
          default_value = "false", default_missing_value = "true", value_parser = parse_switch)]
    erase_extend: bool,
    /// Program and verify, but omit the final reset request
    #[arg(long, value_name = "BOOL", num_args = 0..=1, require_equals = true,
          default_value = "false", default_missing_value = "true", value_parser = parse_switch)]
    download_only: bool,
    /// SDK footer transformation of the image's reserved final 16 bytes
    #[arg(long, value_enum, default_value_t = FooterArg::None)]
    footer: FooterArg,
    /// Official dual-app expansion [default: true]
    #[arg(long, value_name = "BOOL", num_args = 0..=1, require_equals = true,
          default_missing_value = "true", value_parser = parse_switch)]
    dual_app: Option<bool>,
    /// Official dual-UBOOT backup [default: true]
    #[arg(long, value_name = "BOOL", num_args = 0..=1, require_equals = true,
          default_missing_value = "true", value_parser = parse_switch)]
    dual_uboot: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum FooterArg {
    None,
    Dll22,
}
impl From<FooterArg> for Footer {
    fn from(value: FooterArg) -> Self {
        match value {
            FooterArg::None => Footer::None,
            FooterArg::Dll22 => Footer::Dll22,
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::List(args) => list(args),
        Command::Inspect(args) => inspect(args),
        Command::Flash(args) => flash(args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("jieli-flasher: {error}");
            ExitCode::FAILURE
        }
    }
}

fn parse_switch(value: &str) -> Result<bool, String> {
    match value {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        other => Err(format!("expected true or false, not {other:?}")),
    }
}

fn parse_hex_id(value: &str) -> Result<u16, String> {
    let digits = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    if digits.is_empty() || digits.len() > 4 {
        return Err(format!(
            "expected 1-4 hexadecimal digits, optionally prefixed with 0x, not {value:?}"
        ));
    }
    u16::from_str_radix(digits, 16).map_err(|e| format!("invalid hexadecimal ID {value:?}: {e}"))
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn list(args: ListArgs) -> Result<(), String> {
    let rows = scsi::list_storage_devices(&args.devices).map_err(|e| e.to_string())?;
    print_json(&rows.iter().map(ListingJson::from).collect::<Vec<_>>())
}

fn inspect(args: InspectArgs) -> Result<(), String> {
    let path = &args.package;
    let data = read_package(path)?;
    let report = ufw::inspect_ufw(&data).map_err(|e| format!("{}: {e}", path.display()))?;
    print_json(&InspectionJson::from(&report))
}

fn flash(args: FlashArgs) -> Result<(), String> {
    let defaults = LayoutOptions::default();
    let preparation = PreparationOptions {
        layout: LayoutOptions {
            dual_app: args.dual_app.unwrap_or(defaults.dual_app),
            dual_uboot: args.dual_uboot.unwrap_or(defaults.dual_uboot),
        },
        footer: args.footer.into(),
    };
    let options = FlashOptions {
        inspect_only: args.inspect_only,
        erase_extend: args.erase_extend,
        download_only: args.download_only,
        expected_vid: args.vid,
        expected_pid: args.pid,
    };
    let device = args.device.as_str();
    let package_path = args.root.join(&args.ufw);
    let data = read_package(&package_path)?;
    let prepared = ufw::prepare_ufw(&data, preparation)
        .map_err(|e| format!("{}: {e}", package_path.display()))?;
    let device_path = scsi::resolve_device_path(device).map_err(|e| format!("{device}: {e}"))?;
    let mut transport = NativeScsiTransport::open(&device_path)
        .map_err(|e| format!("{}: {e}", device_path.display()))?;
    let mut last_phase = None;
    let result = flash_package(&mut transport, &prepared, &options, |p| {
        if last_phase != Some(p.phase) {
            last_phase = Some(p.phase);
            eprintln!("jieli-flasher: {:?} ({} steps)", p.phase, p.total);
        }
        if p.phase == FlashPhase::Program && p.total > 0 && (p.completed + 1) % 100 == 0 {
            eprintln!("jieli-flasher: program {}/{}", p.completed + 1, p.total);
        }
    });
    match result {
        Ok(report) => print_json(&ReportJson::new(&device_path, &package_path, &report, None)),
        Err(error) => {
            // A session that got past target discovery still reports how far
            // it got, notably whether the image was verified before the error.
            if let Some(partial) = error.partial_report() {
                let message = error.to_string();
                print_json(&ReportJson::new(
                    &device_path,
                    &package_path,
                    partial,
                    Some(&message),
                ))?;
            }
            Err(format!("{}: {error}", device_path.display()))
        }
    }
}

fn read_package(path: &Path) -> Result<Vec<u8>, String> {
    let limit = (MAX_IMAGE_SIZE as u64) * 4;
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if size > limit {
        return Err(format!("{}: {size} bytes exceeds {limit}", path.display()));
    }
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// JSON projection (absent optional values are omitted)
// ---------------------------------------------------------------------------

fn hex16(value: u16) -> String {
    format!("{value:04X}")
}

#[derive(Serialize)]
struct ListingJson<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vendor: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    product: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inquiry_source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usb_vid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usb_pid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}
impl<'a> From<&'a StorageListing> for ListingJson<'a> {
    fn from(row: &'a StorageListing) -> Self {
        let inquiry = row.inquiry.as_ref().map(|(i, _)| i);
        Self {
            device: row.device.as_ref().map(|p| p.display().to_string()),
            input: row.input.as_deref(),
            vendor: inquiry.map(|i| i.vendor.as_str()),
            product: inquiry.map(|i| i.product.as_str()),
            revision: inquiry.map(|i| i.revision.as_str()),
            inquiry_source: row.inquiry.as_ref().map(|(_, source)| match source {
                InquirySource::Device => "device",
                InquirySource::KernelCache => "kernel-cache",
            }),
            usb_vid: row.usb_vid.map(hex16),
            usb_pid: row.usb_pid.map(hex16),
            error: row.error.as_deref(),
        }
    }
}

#[derive(Serialize)]
struct EntryJson<'a> {
    #[serde(rename = "type")]
    entry_type: u16,
    index: u16,
    crc: u16,
    offset: u32,
    size: u32,
    allocated: u32,
    name: &'a str,
    encryption_offset: u32,
    encryption_size: u32,
    integrity: &'a str,
}
impl<'a> From<&'a EntryInspection> for EntryJson<'a> {
    fn from(e: &'a EntryInspection) -> Self {
        Self {
            entry_type: e.entry.entry_type,
            index: e.entry.index,
            crc: e.entry.crc,
            offset: e.entry.offset,
            size: e.entry.size,
            allocated: e.entry.allocated,
            name: &e.entry.name,
            encryption_offset: e.entry.encryption_offset,
            encryption_size: e.entry.encryption_size,
            integrity: &e.integrity,
        }
    }
}
#[derive(Serialize)]
struct VariantJson<'a> {
    entry: &'a str,
    #[serde(rename = "type")]
    entry_type: u16,
    alignment: u32,
    eoffset: u32,
    size: usize,
}
impl<'a> From<&'a VariantInspection> for VariantJson<'a> {
    fn from(v: &'a VariantInspection) -> Self {
        Self {
            entry: &v.entry,
            entry_type: v.entry_type,
            alignment: v.alignment,
            eoffset: v.eoffset,
            size: v.size,
        }
    }
}
#[derive(Serialize)]
struct InspectionJson<'a> {
    chip: &'a str,
    image_size: u32,
    entries: Vec<EntryJson<'a>>,
    variants: Vec<VariantJson<'a>>,
    compatible_families: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    preparation_error: Option<&'a str>,
    eoffset: u32,
}
impl<'a> From<&'a UfwInspection> for InspectionJson<'a> {
    fn from(report: &'a UfwInspection) -> Self {
        Self {
            chip: &report.chip,
            image_size: report.image_size,
            entries: report.entries.iter().map(EntryJson::from).collect(),
            variants: report.variants.iter().map(VariantJson::from).collect(),
            compatible_families: &report.compatible_families,
            preparation_error: report.preparation_error.as_deref(),
            eoffset: report.eoffset,
        }
    }
}

#[derive(Serialize)]
struct SelectionJson {
    entry_type: u16,
    device_alignment: u32,
    image_alignment: u32,
    eoffset: u32,
    header_offset: Option<usize>,
    package_image_bytes: usize,
    prepared_image_bytes: usize,
}
impl From<&ImageSelection> for SelectionJson {
    fn from(s: &ImageSelection) -> Self {
        Self {
            entry_type: s.entry_type,
            device_alignment: s.device_alignment,
            image_alignment: s.image_alignment,
            eoffset: s.eoffset,
            header_offset: s.header_offset,
            package_image_bytes: s.package_image_bytes,
            prepared_image_bytes: s.prepared_image_bytes,
        }
    }
}
#[derive(Serialize)]
struct IdentityJson<'a> {
    vid: &'a str,
    pid: &'a str,
}
impl<'a> From<&'a ProductIdentity> for IdentityJson<'a> {
    fn from(i: &'a ProductIdentity) -> Self {
        Self {
            vid: &i.vid,
            pid: &i.pid,
        }
    }
}
#[derive(Serialize)]
struct ReportJson<'a> {
    device: String,
    ufw: String,
    family: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    loader_size: Option<usize>,
    ram_base: String,
    jedec_id: String,
    transfer_limit: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_name: Option<&'a str>,
    image_size: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    selection: Option<SelectionJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    identity: Option<IdentityJson<'a>>,
    ram_writes: usize,
    ram_reads: usize,
    operation_count: usize,
    erase_bytes: u32,
    opaque_crc_valid: bool,
    opaque_verified: bool,
    flash_verified: bool,
    reset_requested: bool,
    reset_acknowledged: bool,
    reset_disconnected: bool,
    /// Present only on a failed session's partial report.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}
impl<'a> ReportJson<'a> {
    fn new(device: &Path, package: &Path, report: &'a FlashReport, error: Option<&'a str>) -> Self {
        let selection = report.selection.as_ref();
        Self {
            device: device.display().to_string(),
            ufw: package.display().to_string(),
            family: &report.family,
            loader_size: loaders::lookup(&report.family)
                .ok()
                .map(|f| f.payload.len()),
            ram_base: format!("{:#x}", report.ram_base),
            jedec_id: format!("{:#08x}", report.jedec),
            transfer_limit: report.transfer_limit,
            image_name: selection.map(|s| s.entry.as_str()),
            image_size: report.image_bytes,
            selection: selection.map(SelectionJson::from),
            identity: report.identity.as_ref().map(IdentityJson::from),
            ram_writes: report.ram_writes,
            ram_reads: report.ram_reads,
            operation_count: report.flash_operations,
            erase_bytes: report.erase_bytes,
            opaque_crc_valid: report.opaque_crc_valid,
            opaque_verified: report.opaque_verified,
            flash_verified: report.flash_verified,
            reset_requested: report.reset_requested,
            reset_acknowledged: report.reset_acknowledged,
            reset_disconnected: report.reset_disconnected,
            error,
        }
    }
}

fn print_json(value: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hex_ids() {
        assert_eq!(parse_hex_id("35BB"), Ok(0x35bb));
        assert_eq!(parse_hex_id("0xa220"), Ok(0xa220));
        assert_eq!(parse_hex_id("0"), Ok(0));
        for bad in ["", "0x", "12345", "xyz", "-1"] {
            assert!(parse_hex_id(bad).is_err(), "{bad}");
        }
    }
    fn flash_args(args: &[&str]) -> Result<FlashArgs, clap::Error> {
        let argv = ["jieli-flasher", "flash"].iter().chain(args);
        Cli::try_parse_from(argv).map(|cli| match cli.command {
            Command::Flash(flash) => flash,
            other => panic!("expected flash, got {other:?}"),
        })
    }
    #[test]
    fn cli_definition_is_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
    #[test]
    fn switch_values() {
        assert_eq!(parse_switch("1"), Ok(true));
        assert_eq!(parse_switch("false"), Ok(false));
        assert!(parse_switch("maybe").is_err());
    }
    #[test]
    fn flash_options() {
        let p = flash_args(&[
            "--device",
            "/dev/sg1",
            "--ufw=a.ufw",
            "--inspect-only",
            "--dual-app=false",
            "--vid",
            "0x35bb",
            "--footer",
            "dll22",
            "--device=/dev/sg2",
        ])
        .unwrap();
        assert_eq!(p.device, "/dev/sg2");
        assert_eq!(p.ufw, Path::new("a.ufw"));
        assert_eq!(p.root, Path::new("."));
        assert!(p.inspect_only && !p.erase_extend && !p.download_only);
        assert_eq!((p.dual_app, p.dual_uboot), (Some(false), None));
        assert_eq!((p.vid, p.pid), (Some(0x35bb), None));
        assert_eq!(p.footer, FooterArg::Dll22);
        for bad in [
            &["--device", "/dev/sg1"][..],
            &["--ufw", "a.ufw"],
            &["--device", "d", "--ufw", "a", "--bogus"],
            &["--device", "d", "--ufw", "a", "--dual-app=maybe"],
            &["--device", "d", "--ufw", "a", "--footer", "dll21"],
            &["--device", "d", "--ufw", "a", "--pid", "12345"],
            &["--device", "d", "--ufw", "a", "extra"],
            &["--device"],
        ] {
            assert!(flash_args(bad).is_err(), "{bad:?}");
        }
    }
    #[test]
    fn list_and_inspect_arguments() {
        let cli =
            Cli::try_parse_from(["jieli-flasher", "list", "--device", "a", "--device=b"]).unwrap();
        let Command::List(list) = cli.command else {
            panic!("expected list");
        };
        assert_eq!(list.devices, [PathBuf::from("a"), PathBuf::from("b")]);
        assert!(Cli::try_parse_from(["jieli-flasher", "list", "extra"]).is_err());
        assert!(Cli::try_parse_from(["jieli-flasher", "inspect"]).is_err());
        assert!(Cli::try_parse_from(["jieli-flasher", "inspect", "a.ufw", "b.ufw"]).is_err());
        assert!(Cli::try_parse_from(["jieli-flasher", "bogus"]).is_err());
    }
    #[test]
    fn listing_omits_absent_fields() {
        let row = StorageListing {
            input: Some("E:".into()),
            error: Some("not found".into()),
            ..StorageListing::default()
        };
        assert_eq!(
            serde_json::to_value(ListingJson::from(&row)).unwrap(),
            serde_json::json!({ "input": "E:", "error": "not found" })
        );
    }
}
