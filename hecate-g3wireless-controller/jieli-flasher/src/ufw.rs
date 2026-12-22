//! Bounds-checked new-UFW container and top-level JLFS inspector.
//! All preparation is offline; selection occurs only after a validated FC86 reply.
use crate::{
    codec::{crc16, xor_stream},
    invalid, layout, le16, le32,
    loaders::{Family, RecordFormat, CATALOG},
    plan::validate_image_geometry,
    resource_limit, span, Result,
};
pub const MAX_IMAGE_SIZE: usize = 4 * 1024 * 1024;
/// Largest accepted UFW directory; official packages carry 10-13 entries.
pub const MAX_ENTRIES: usize = 64;
/// Largest accepted sum of entry sizes. Entries may overlap, so this bounds
/// the CRC work and decoded copies of a small crafted package.
pub const MAX_AGGREGATE_DECODED_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct UfwEntry {
    pub entry_type: u16,
    pub index: u16,
    pub crc: u16,
    pub offset: u32,
    pub size: u32,
    pub allocated: u32,
    pub encryption_offset: u32,
    pub encryption_size: u32,
    pub name: String,
}
#[derive(Debug)]
pub struct UfwPackage<'a> {
    pub chip: String,
    pub image_size: u32,
    pub entries: Vec<UfwEntry>,
    data: &'a [u8],
}
fn name(data: &[u8]) -> String {
    String::from_utf8_lossy(data)
        .trim_end_matches(['\0', '\u{fffd}'])
        .to_owned()
}
fn binary_name(data: &[u8]) -> String {
    let end = data
        .iter()
        .rposition(|b| *b != 0 && *b != 255)
        .map_or(0, |i| i + 1);
    String::from_utf8_lossy(&data[..end]).into_owned()
}
pub fn parse_ufw(data: &[u8]) -> Result<UfwPackage<'_>> {
    if data.len() < 64 {
        return Err(invalid("short UFW header"));
    }
    let h = xor_stream(&data[..64], 0xffff);
    if crc16(&h[2..]) != le16(&h) {
        return Err(invalid("UFW header CRC"));
    }
    let count = le16(&h[8..]) as usize;
    if count > MAX_ENTRIES {
        return Err(resource_limit(format!(
            "{count} directory entries exceed {MAX_ENTRIES}"
        )));
    }
    let end = 64 + count * 80;
    if end > data.len() {
        return Err(invalid("UFW table bounds"));
    }
    if crc16(&data[64..end]) != le16(&h[2..]) {
        return Err(invalid("UFW table CRC"));
    }
    let mut entries = Vec::new();
    for encoded in data[64..end].as_chunks::<80>().0 {
        let r = xor_stream(encoded, 0xffff);
        let e = UfwEntry {
            entry_type: le16(&r),
            index: le16(&r[2..]),
            crc: le16(&r[4..]),
            offset: le32(&r[8..]),
            size: le32(&r[12..]),
            allocated: le32(&r[16..]),
            encryption_offset: le32(&r[20..]),
            encryption_size: le32(&r[24..]),
            name: binary_name(&r[64..80]),
        };
        span(data, e.offset, e.size)?;
        entries.push(e);
    }
    let total: u64 = entries.iter().map(|e| u64::from(e.size)).sum();
    if total > MAX_AGGREGATE_DECODED_BYTES {
        return Err(resource_limit(format!(
            "{total} aggregate entry bytes exceed {MAX_AGGREGATE_DECODED_BYTES}"
        )));
    }
    Ok(UfwPackage {
        chip: name(&h[16..64]),
        image_size: le32(&h[4..]),
        entries,
        data,
    })
}
impl UfwPackage<'_> {
    pub fn bytes(&self, e: &UfwEntry) -> Result<&[u8]> {
        span(self.data, e.offset, e.size)
    }
    pub fn verify(&self, e: &UfwEntry) -> Result<()> {
        if crc16(self.bytes(e)?) != e.crc {
            return Err(invalid(format!("UFW data CRC for {}", e.name)));
        }
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub struct JlfsEntry {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub flags: u8,
    pub crc: u16,
    pub last: bool,
}
#[derive(Clone, Debug)]
pub struct JlfsInspection {
    pub header_offset: usize,
    pub chip: u8,
    pub alignment_code: u8,
    pub entries: Vec<JlfsEntry>,
}
fn decoded_header(raw: &[u8]) -> Result<Vec<u8>> {
    let h = xor_stream(raw, 0xffff);
    if h.len() != 32 || crc16(&h[2..]) != le16(&h) {
        return Err(invalid("JLFS header CRC"));
    }
    Ok(h)
}
pub fn inspect_jlfs(image: &[u8]) -> Result<JlfsInspection> {
    let base = [0, 0x1000, 0x10000, 0x80000, 0x100000, 0x180000]
        .into_iter()
        .find(|&p| {
            image
                .get(p..p + 32)
                .is_some_and(|b| decoded_header(b).is_ok_and(|h| le16(&h) != 0))
        })
        .ok_or_else(|| invalid("no valid JLFS flash header"))?;
    let header = decoded_header(&image[base..base + 32])?;
    let mut entries = Vec::new();
    for raw in image[base + 32..].as_chunks::<32>().0 {
        let h = decoded_header(raw)?;
        let entry = JlfsEntry {
            name: binary_name(&h[16..]),
            offset: le32(&h[4..]),
            size: le32(&h[8..]),
            flags: h[12],
            crc: le16(&h[2..]),
            last: le16(&h[14..]) != 0,
        };
        let last = entry.last;
        entries.push(entry);
        if last {
            return Ok(JlfsInspection {
                header_offset: base,
                chip: header[12],
                alignment_code: header[13],
                entries,
            });
        }
    }
    Err(invalid("unterminated JLFS top-level table"))
}
pub fn jlfs_file(image: &[u8], file_name: &str) -> Result<Vec<u8>> {
    let fs = inspect_jlfs(image)?;
    let matches: Vec<_> = fs.entries.iter().filter(|e| e.name == file_name).collect();
    if matches.len() != 1 {
        return Err(invalid(format!(
            "JLFS file {file_name:?} missing or duplicated"
        )));
    }
    let e = matches[0];
    if e.flags & 0x10 != 0 || e.flags & 0xf != 2 {
        return Err(invalid("JLFS entry is not a regular file"));
    }
    let start = e
        .offset
        .checked_add(fs.header_offset as u32)
        .ok_or_else(|| invalid("JLFS offset overflow"))?;
    let data = span(image, start, e.size)?;
    if crc16(data) != e.crc {
        return Err(invalid(format!("JLFS file CRC for {file_name}")));
    }
    Ok(data.to_vec())
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigTag {
    pub key: String,
    pub value: Vec<u8>,
}
pub fn configuration_tags(config: &[u8]) -> Result<Vec<ConfigTag>> {
    if config.len() < 34 {
        return Err(invalid("configuration too short"));
    }
    let mut pos = 34;
    let mut tags = Vec::new();
    while pos < config.len() {
        if config[pos] == 255
            && (pos + 1 == config.len() || !config[pos + 1].is_ascii_alphanumeric())
        {
            pos += 1;
            continue;
        }
        let n = config[pos] as usize;
        let key_end = config[pos + 1..]
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| invalid("unterminated configuration key"))?
            + pos
            + 1;
        let value = key_end + 1;
        if n > config.len() - value {
            return Err(invalid("configuration value bounds"));
        }
        tags.push(ConfigTag {
            key: String::from_utf8_lossy(&config[pos + 1..key_end]).into_owned(),
            value: config[value..value + n].to_vec(),
        });
        pos = value + n;
    }
    Ok(tags)
}
pub fn configuration_offset(config: &[u8]) -> Result<u32> {
    // Preserve the DLL's first-key-wins policy.
    for tag in configuration_tags(config)? {
        if tag.key == "EOFFSET" {
            return tag
                .value
                .first()
                .map(|v| (*v as u32) << 12)
                .ok_or_else(|| invalid("empty EOFFSET"));
        }
    }
    Ok(0)
}
pub fn classify_image(image: &[u8]) -> Result<Option<(u32, u32)>> {
    if image.len() < 128 {
        return Err(invalid("short image headers"));
    }
    let h = decoded_header(&image[..32])?;
    if h[13] == 255 {
        return Ok(Some((4096, 0)));
    }
    if h[13] != 1 && h[13] != 16 {
        return Ok(None);
    }
    let variant = xor_stream(&image[0x60..0x80], 0xffff);
    let offset = match le16(&variant[2..]) {
        0xffff => 0,
        0xff => 0x1000,
        0xfff | 0xff00 => 0x10000,
        _ => return Ok(None),
    };
    Ok(Some(((h[13] as u32) << 8, offset)))
}
#[derive(Clone, Debug)]
pub struct FlashParameter {
    pub jedec: u32,
    pub data: Vec<u8>,
}
fn package_data_key(pkg: &UfwPackage<'_>) -> Result<u16> {
    let Some(e) = pkg
        .entries
        .iter()
        .find(|e| e.entry_type == 255 && e.name == "tail.bin")
    else {
        return Ok(0);
    };
    pkg.verify(e)?;
    let d = pkg.bytes(e)?;
    if d.len() < 64
        || d[34..40] != [0x13, 0x92, 0x65, 0x36, 0x73, 0x42]
        || &d[48..54] != b"JLUFW\0"
        || crc16(&d[..32]) != le16(&d[32..])
    {
        return Err(invalid("invalid package data-key trailer"));
    }
    let t = d[..16].iter().fold(0u8, |a, b| a.wrapping_add(*b));
    let t = if t <= 16 {
        0x55
    } else if t >= 224 {
        0xaa
    } else {
        t
    };
    Ok((0..16).fold(0, |key, i| {
        key | if d[15 - i] ^ d[16 + i] < t { 1 << i } else { 0 }
    }))
}
pub fn parse_flash_parameters(data: &[u8]) -> Result<Vec<FlashParameter>> {
    if data.len() < 16 || crc16(&data[6..16]) != le16(&data[4..]) {
        return Err(invalid("flash parameter header CRC"));
    }
    let count = le32(&data[12..]) as u64;
    if count * 16 + 16 > data.len() as u64 {
        return Err(invalid("flash parameter directory bounds"));
    }
    let mut parameters = Vec::new();
    for h in data[16..16 + count as usize * 16].as_chunks::<16>().0 {
        if crc16(&h[2..]) != le16(h) {
            return Err(invalid("flash parameter entry CRC"));
        }
        let value = span(data, le32(&h[8..]), le32(&h[12..]))?;
        if crc16(value) != le16(&h[2..]) {
            return Err(invalid("flash parameter payload CRC"));
        }
        parameters.push(FlashParameter {
            jedec: le32(&h[4..]),
            data: value.to_vec(),
        });
    }
    Ok(parameters)
}
fn load_flash_parameters(pkg: &UfwPackage<'_>) -> Result<Vec<FlashParameter>> {
    let mut parameters = Vec::new();
    for e in pkg.entries.iter().filter(|e| e.name == "params_flash.bin") {
        if e.allocated < e.size
            || e.encryption_offset as u64 + e.encryption_size as u64 > e.allocated as u64
        {
            return Err(invalid("flash parameter allocation/cipher bounds"));
        }
        let mut data = span(pkg.data, e.offset, e.allocated)?.to_vec();
        if e.encryption_size != 0 {
            let key = package_data_key(pkg)?;
            for pos in (0..e.encryption_size as usize).step_by(32) {
                let first = e.encryption_offset as usize + pos;
                let last = first + 32.min(e.encryption_size as usize - pos);
                let seed = ((e.offset as u64 + pos as u64) >> 2) as u16 ^ key;
                let decoded = xor_stream(&data[first..last], seed);
                data[first..last].copy_from_slice(&decoded);
            }
        }
        data.truncate(e.size as usize);
        if crc16(&data) != e.crc {
            return Err(invalid("flash parameter outer CRC"));
        }
        parameters = parse_flash_parameters(&data)?;
    }
    Ok(parameters)
}
#[derive(Clone, Copy, Debug)]
pub struct ImageRegion {
    pub offset: u32,
    pub size: u32,
}
fn otp_config_slot(image: &[u8]) -> Result<Option<ImageRegion>> {
    let fs = inspect_jlfs(image)?;
    for e in fs.entries {
        if e.name == "otp_cfg" {
            if e.offset == 0 || e.size == 0 {
                return Ok(None);
            }
            span(image, e.offset, e.size)?;
            return Ok(Some(ImageRegion {
                offset: e.offset,
                size: e.size,
            }));
        }
    }
    Ok(None)
}
pub fn apply_flash_parameters(
    image: &[u8],
    slot: Option<ImageRegion>,
    parameters: &[FlashParameter],
    jedec: u32,
) -> Result<Vec<u8>> {
    let mut result = image.to_vec();
    if let Some(slot) = slot {
        span(image, slot.offset, slot.size)?;
        let entry = parameters
            .iter()
            .find(|e| e.jedec == jedec)
            .ok_or_else(|| {
                invalid(format!(
                    "otp_cfg requires parameters for live JEDEC {jedec:#x}"
                ))
            })?;
        if entry.data.is_empty() || entry.data.len() > slot.size as usize {
            return Err(invalid("otp_cfg slot capacity/empty parameters"));
        }
        result[slot.offset as usize..slot.offset as usize + entry.data.len()]
            .copy_from_slice(&entry.data);
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug)]
pub struct LayoutOptions {
    pub dual_app: bool,
    pub dual_uboot: bool,
}
impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            dual_app: true,
            dual_uboot: true,
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub enum Footer {
    #[default]
    None,
    Dll22,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct PreparationOptions {
    pub layout: LayoutOptions,
    pub footer: Footer,
}
#[derive(Clone, Debug)]
struct ImageVariant {
    entry: UfwEntry,
    alignment: u32,
    eoffset: u32,
    data: Vec<u8>,
    otp: Option<ImageRegion>,
}
/// Private owned inputs prevent callers from bypassing package validation.
#[derive(Clone, Debug)]
pub struct PreparedPackage {
    pub(crate) chip: u8,
    pub(crate) config: Vec<u8>,
    pub(crate) opaque: [u8; 256],
    variants: Vec<ImageVariant>,
    parameters: Vec<FlashParameter>,
    eoffset: u32,
    options: PreparationOptions,
}
impl PreparedPackage {
    pub fn chip(&self) -> u8 {
        self.chip
    }
    pub fn eoffset(&self) -> u32 {
        self.eoffset
    }
    pub(crate) fn ram_for_family(&self, f: &Family) -> Vec<u8> {
        let n = f.payload.len() + self.config.len();
        let mut ram = vec![0; n.div_ceil(512) * 512];
        ram[..f.payload.len()].copy_from_slice(f.payload);
        ram[f.payload.len()..n].copy_from_slice(&self.config);
        ram
    }
    /// Variants selectable for the package EOFFSET, last match preferred.
    fn selectable(&self) -> impl Iterator<Item = &ImageVariant> {
        self.variants
            .iter()
            .rev()
            .filter(move |v| v.eoffset == self.eoffset)
    }
    /// Footer, live-JEDEC flash parameters (when known) and official layout,
    /// followed by the planner's geometry check.
    fn build_image(&self, v: &ImageVariant, jedec: Option<u32>) -> Result<Vec<u8>> {
        let image = apply_footer(v.data.clone(), self.options.footer)?;
        let image = match jedec {
            Some(jedec) => apply_flash_parameters(&image, v.otp, &self.parameters, jedec)?,
            None => image,
        };
        let image = prepare_layout(&image, self.eoffset, self.options.layout)?;
        validate_image_geometry(image.len(), self.eoffset)?;
        Ok(image)
    }
    /// Everything about a variant that does not depend on the live device.
    fn validate_offline(&self, v: &ImageVariant) -> Result<()> {
        if let Some(slot) = v.otp {
            if self.parameters.is_empty() {
                return Err(invalid(format!(
                    "{}: otp_cfg slot without params_flash.bin parameters",
                    v.entry.name
                )));
            }
            if self
                .parameters
                .iter()
                .any(|p| p.data.is_empty() || p.data.len() > slot.size as usize)
            {
                return Err(invalid(format!(
                    "{}: flash parameters empty or larger than the otp_cfg slot",
                    v.entry.name
                )));
            }
        }
        self.build_image(v, None)
            .map(drop)
            .map_err(|e| layout(format!("{}: {e}", v.entry.name)))
    }
    pub fn select_image(
        &self,
        record: &[u8],
        family: &Family,
        jedec: u32,
    ) -> Result<(Vec<u8>, ImageSelection)> {
        let (alignment, header_offset) = device_alignment(record, family)?;
        let group = if alignment == 256 { 256 } else { 4096 };
        let v = self
            .selectable()
            .find(|v| v.alignment == group)
            .ok_or_else(|| {
                invalid(format!(
                    "no UFW image for alignment {group}, EOFFSET {:#x}",
                    self.eoffset
                ))
            })?;
        let image = self.build_image(v, Some(jedec))?;
        let selection = ImageSelection {
            entry: v.entry.name.clone(),
            entry_type: v.entry.entry_type,
            family: family.name.into(),
            device_alignment: alignment,
            image_alignment: group,
            eoffset: self.eoffset,
            header_offset,
            package_image_bytes: v.data.len(),
            prepared_image_bytes: image.len(),
        };
        Ok((image, selection))
    }
}
/// The SDK footer transformation of the image's reserved final 16 bytes.
fn apply_footer(mut image: Vec<u8>, footer: Footer) -> Result<Vec<u8>> {
    if matches!(footer, Footer::Dll22) {
        if image.len() < 16 {
            return Err(layout("image too short for SDK footer"));
        }
        let end = image.len() - 16;
        let marker = b"dll\x0022\x00";
        if image[end..end + 7] != [255; 7] && &image[end..end + 7] != marker {
            return Err(layout("SDK footer neither blank nor dll22"));
        }
        image[end..end + 7].copy_from_slice(marker);
    }
    Ok(image)
}
#[derive(Clone, Debug)]
pub struct ImageSelection {
    pub entry: String,
    pub entry_type: u16,
    pub family: String,
    pub device_alignment: u32,
    pub image_alignment: u32,
    pub eoffset: u32,
    pub header_offset: Option<usize>,
    pub package_image_bytes: usize,
    pub prepared_image_bytes: usize,
}
pub fn prepare_ufw(data: &[u8], options: PreparationOptions) -> Result<PreparedPackage> {
    let pkg = parse_ufw(data)?;
    prepare_package(&pkg, options)
}
fn prepare_package(pkg: &UfwPackage<'_>, options: PreparationOptions) -> Result<PreparedPackage> {
    let parameters = load_flash_parameters(pkg)?;
    let mut variants = Vec::new();
    let mut config = Vec::new();
    let mut chip = None;
    for e in pkg
        .entries
        .iter()
        .filter(|e| e.entry_type == 0 || (0x20..=0x24).contains(&e.entry_type))
    {
        pkg.verify(e)?;
        let image = pkg.bytes(e)?;
        if image.len() > MAX_IMAGE_SIZE {
            return Err(layout(format!(
                "{}: {} bytes exceed the {MAX_IMAGE_SIZE}-byte planner bound",
                e.name,
                image.len()
            )));
        }
        if e.entry_type == 0 {
            config = jlfs_file(image, "isd_config.ini")?;
            chip = Some(decoded_header(&image[..32])?[12]);
        }
        if let Some((alignment, eoffset)) = classify_image(image)? {
            variants.push(ImageVariant {
                entry: e.clone(),
                alignment,
                eoffset,
                data: image.to_vec(),
                otp: otp_config_slot(image)?,
            });
        }
    }
    if config.len() < 34 || variants.is_empty() {
        return Err(invalid(
            "missing type-0 binary configuration or supported image layouts",
        ));
    }
    let chip = chip.ok_or_else(|| invalid("missing package CPU discriminator"))?;
    let eoffset = configuration_offset(&config)?;
    let mut opaque = [0; 256];
    opaque[..2].copy_from_slice(&config[32..34]);
    opaque[2..34].copy_from_slice(&config[..32]);
    let prepared = PreparedPackage {
        chip,
        config,
        opaque,
        variants,
        parameters,
        eoffset,
        options,
    };
    // Every image that a device could select must be programmable; only the
    // JEDEC-specific parameter copy and the erase extent remain live checks.
    if prepared.selectable().next().is_none() {
        return Err(layout(format!("no image variant for EOFFSET {eoffset:#x}")));
    }
    prepared
        .selectable()
        .try_for_each(|v| prepared.validate_offline(v))?;
    Ok(prepared)
}
pub fn prepare_layout(image: &[u8], offset: u32, options: LayoutOptions) -> Result<Vec<u8>> {
    if image.len() > MAX_IMAGE_SIZE {
        return Err(layout("image exceeds planner bounds"));
    }
    let mut data = image.to_vec();
    if options.dual_app && image.len() >= 512 {
        let fs = inspect_jlfs(image)?;
        let mut first = 0;
        let mut second = 0;
        for e in &fs.entries {
            if e.name == "app_dir_head" || e.name == "app_dir_head2" {
                let p = e
                    .offset
                    .checked_sub(32)
                    .ok_or_else(|| layout("dual-app directory offset underflow"))?
                    as usize;
                if e.name == "app_dir_head" {
                    first = p
                } else {
                    second = p
                }
            }
            if first != 0 && second != 0 {
                break;
            }
        }
        if first != 0 && second != 0 && first < image.len() && image.len() <= second {
            let n = second
                .checked_add(image.len() - first)
                .ok_or_else(|| layout("dual-app overflow"))?;
            if n > MAX_IMAGE_SIZE {
                return Err(layout("dual-app image exceeds planner bounds"));
            }
            data.resize(n, 255);
            data[second..].copy_from_slice(&image[first..]);
        }
    }
    if ![0, 0x1000, 0x10000].contains(&offset) {
        return Err(layout("unsupported EOFFSET"));
    }
    if data.len() + offset as usize > MAX_IMAGE_SIZE {
        return Err(layout("prefixed image exceeds planner bounds"));
    }
    if options.dual_uboot && offset == 0x10000 && data.len() < 0x8000 {
        return Err(layout("dual-UBOOT requires first 0x8000 bytes"));
    }
    let mut result = vec![255; data.len() + offset as usize];
    result[offset as usize..].copy_from_slice(&data);
    if options.dual_uboot && offset == 0x10000 {
        result[0x1000..0x9000].copy_from_slice(&data[..0x8000]);
    }
    Ok(result)
}
pub fn validate_product_record(record: &[u8], family: &Family) -> Result<()> {
    let size = if family.record == RecordFormat::PdcBlock {
        0x104
    } else {
        0xc4
    };
    if record.len() < size {
        return Err(invalid("FC86 response too short"));
    }
    if le16(record) != crc16(&record[2..size]) {
        return Err(invalid("FC86 CRC mismatch"));
    }
    if le16(&record[2..]) != 0 {
        return Err(invalid(format!(
            "FC86 rejected configuration: status {:04x}",
            le16(&record[2..])
        )));
    }
    Ok(())
}
pub fn device_alignment(record: &[u8], family: &Family) -> Result<(u32, Option<usize>)> {
    validate_product_record(record, family)?;
    let fixed = match family.record {
        RecordFormat::Headers => false,
        RecordFormat::PdcBlock => [0xc4, 0xe4]
            .iter()
            .any(|&off| &record[off..off + 4] == b"pdc:"),
        RecordFormat::XorVidPid => true,
    };
    if fixed {
        return Ok((4096, None));
    }
    for off in [4, 0x44, 0x84] {
        if let Ok(h) = decoded_header(&record[off..off + 32]) {
            return Ok(((h[13] as u32) << 8, Some(off)));
        }
    }
    Ok((4096, None))
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProductIdentity {
    pub vid: String,
    pub pid: String,
}
fn product_string(bytes: &[u8]) -> String {
    let end = bytes.iter().rposition(|b| *b != 255).map_or(0, |i| i + 1);
    let bytes = &bytes[..end];
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}
pub fn product_identity(record: &[u8], family: &Family) -> Result<ProductIdentity> {
    validate_product_record(record, family)?;
    if family.record == RecordFormat::PdcBlock {
        for off in [0xc4, 0xe4] {
            if &record[off..off + 4] == b"pdc:" {
                return Ok(ProductIdentity {
                    vid: String::new(),
                    pid: product_string(&record[off + 20..off + 32]),
                });
            }
        }
    }
    if family.record == RecordFormat::XorVidPid {
        for off in [0x44, 0x84] {
            let vid = xor_stream(&record[off..off + 32], 0xffff);
            let pid = xor_stream(&record[off + 32..off + 64], 0xffff);
            if &vid[..4] == b"vid:" {
                return Ok(ProductIdentity {
                    vid: product_string(&vid[4..]),
                    pid: product_string(&pid[4..]),
                });
            }
        }
    }
    for off in [4, 0x44, 0x84] {
        if decoded_header(&record[off..off + 32]).is_ok() {
            // Raw identity must be copied before header-level XOR decoding.
            return Ok(ProductIdentity {
                vid: product_string(&record[off + 4..off + 8]),
                pid: product_string(&record[off + 16..off + 32]),
            });
        }
    }
    Err(invalid("FC86 has no CRC-valid product identity header"))
}
#[derive(Clone, Debug)]
pub struct EntryInspection {
    pub entry: UfwEntry,
    /// Human-readable integrity outcome.
    pub integrity: String,
    /// True when a CRC (or the decoded parameter table) was checked and matched.
    pub verified: bool,
}
#[derive(Clone, Debug)]
pub struct VariantInspection {
    pub entry: String,
    pub entry_type: u16,
    pub alignment: u32,
    pub eoffset: u32,
    pub size: usize,
}
#[derive(Clone, Debug)]
pub struct UfwInspection {
    pub chip: String,
    pub image_size: u32,
    pub entries: Vec<EntryInspection>,
    pub variants: Vec<VariantInspection>,
    pub compatible_families: Vec<String>,
    pub preparation_error: Option<String>,
    pub eoffset: u32,
}
pub fn inspect_ufw(data: &[u8]) -> Result<UfwInspection> {
    let pkg = parse_ufw(data)?;
    let mut result = UfwInspection {
        chip: pkg.chip.clone(),
        image_size: pkg.image_size,
        entries: Vec::new(),
        variants: Vec::new(),
        compatible_families: Vec::new(),
        preparation_error: None,
        eoffset: 0,
    };
    load_flash_parameters(&pkg)?;
    for e in &pkg.entries {
        let (integrity, verified) = if e.name == "params_flash.bin" {
            ("decoded CRC and parameter table verified", true)
        } else if e.entry_type == 0 || (0x20..=0x24).contains(&e.entry_type) || e.entry_type == 255
        {
            pkg.verify(e)?;
            ("CRC verified", true)
        } else if e.encryption_size == 0 && pkg.verify(e).is_ok() {
            ("raw CRC verified", true)
        } else {
            ("not decoded; member-specific integrity not checked", false)
        };
        result.entries.push(EntryInspection {
            entry: e.clone(),
            integrity: integrity.into(),
            verified,
        });
    }
    match prepare_package(&pkg, PreparationOptions::default()) {
        Ok(p) => {
            result.eoffset = p.eoffset;
            result.compatible_families = CATALOG
                .iter()
                .filter(|f| f.accepts_chip(p.chip))
                .map(|f| f.name.into())
                .collect();
            result.variants = p
                .variants
                .iter()
                .map(|v| VariantInspection {
                    entry: v.entry.name.clone(),
                    entry_type: v.entry.entry_type,
                    alignment: v.alignment,
                    eoffset: v.eoffset,
                    size: v.data.len(),
                })
                .collect();
        }
        Err(e) => result.preparation_error = Some(e.to_string()),
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_packages() {
        for (package, count, config_size, variants) in [
            ("upgrade_device.ufw", 13, 92, 4),
            ("upgrade_dongle.ufw", 10, 76, 2),
        ] {
            let Some(data) = &crate::fixtures::ufw(package) else {
                return;
            };
            let p = parse_ufw(data).unwrap();
            assert_eq!(p.entries.len(), count);
            let prepared = prepare_ufw(data, PreparationOptions::default()).unwrap();
            assert_eq!(prepared.chip, 9);
            assert_eq!(prepared.config.len(), config_size);
            assert_eq!(prepared.variants.len(), variants);
            assert_eq!(prepared.eoffset, 0);
            let inspection = inspect_ufw(data).unwrap();
            assert!(inspection.preparation_error.is_none());
            assert_eq!(inspection.compatible_families, ["br28"]);
            let flash = p.entries.iter().find(|e| e.entry_type == 0).unwrap();
            let fs = inspect_jlfs(p.bytes(flash).unwrap()).unwrap();
            assert!(fs.entries.iter().any(|e| e.name == "isd_config.ini"));
            assert_eq!(
                prepared
                    .ram_for_family(crate::loaders::lookup("br28").unwrap())
                    .len(),
                23040
            );
            // Neither official G3 package carries params_flash.bin.
            assert!(p.entries.iter().all(|e| e.name != "params_flash.bin"));
            assert!(prepared.parameters.is_empty());
        }
    }
    #[test]
    fn reject_corruption_and_truncation() {
        let Some(bytes) = &crate::fixtures::ufw("upgrade_dongle.ufw") else {
            return;
        };
        for n in [0, 1, 63, 64, 100, 500] {
            assert!(parse_ufw(&bytes[..n]).is_err());
        }
        let mut corrupt = bytes.to_vec();
        corrupt[0] ^= 1;
        assert!(parse_ufw(&corrupt).is_err());
        let mut corrupt = bytes.to_vec();
        corrupt[80] ^= 1;
        assert!(parse_ufw(&corrupt).is_err());
        let p = parse_ufw(bytes).unwrap();
        let e = p.entries.iter().find(|e| e.entry_type == 0).unwrap();
        let mut corrupt = bytes.to_vec();
        corrupt[e.offset as usize + 100] ^= 1;
        assert!(prepare_ufw(&corrupt, PreparationOptions::default()).is_err());
    }
    #[test]
    fn tags_and_offsets() {
        let mut c = vec![0; 34];
        c.extend_from_slice(b"\x01EOFFSET\0\x10\x01EOFFSET\0\x01");
        assert_eq!(configuration_offset(&c).unwrap(), 0x10000);
        c.pop();
        assert!(configuration_tags(&c).is_err());
        assert!(configuration_tags(&[0; 33]).is_err());
    }
    #[test]
    fn otp_selection_and_layout() {
        let Some(data) = crate::fixtures::ufw("upgrade_dongle.ufw") else {
            return;
        };
        let p = prepare_ufw(&data, PreparationOptions::default()).unwrap();
        let v = p.variants.iter().find(|v| v.alignment == 256).unwrap();
        if let Some(slot) = v.otp {
            assert!(
                apply_flash_parameters(&v.data, Some(slot), &p.parameters, 0xdeadbeef).is_err()
            );
            let param = p.parameters.iter().find(|v| v.jedec == 0xef4016).unwrap();
            let out =
                apply_flash_parameters(&v.data, Some(slot), &p.parameters, param.jedec).unwrap();
            assert_eq!(
                &out[slot.offset as usize..slot.offset as usize + param.data.len()],
                param.data
            );
        }
        let image = vec![0x42; 0x8000];
        let out = prepare_layout(
            &image,
            0x10000,
            LayoutOptions {
                dual_app: false,
                dual_uboot: true,
            },
        )
        .unwrap();
        assert_eq!(&out[0x1000..0x9000], image);
        assert_eq!(&out[0x10000..], image);
        assert!(out[..0x1000].iter().all(|b| *b == 255));
    }
    /// A CRC-valid container whose entries all span the whole file.
    fn synthetic_ufw(count: u16, entry_size: u32, file_size: usize) -> Vec<u8> {
        let mut data = vec![0u8; file_size];
        let mut table = Vec::new();
        for i in 0..count {
            let mut r = [0u8; 80];
            r[2..4].copy_from_slice(&i.to_le_bytes());
            r[12..16].copy_from_slice(&entry_size.to_le_bytes());
            table.extend(xor_stream(&r, 0xffff));
        }
        let end = (64 + table.len()).min(file_size);
        data[64..end].copy_from_slice(&table[..end - 64]);
        let mut h = [0u8; 64];
        h[8..10].copy_from_slice(&count.to_le_bytes());
        let table_crc = crc16(&data[64..end]);
        h[2..4].copy_from_slice(&table_crc.to_le_bytes());
        let header_crc = crc16(&h[2..]);
        h[..2].copy_from_slice(&header_crc.to_le_bytes());
        data[..64].copy_from_slice(&xor_stream(&h, 0xffff));
        data
    }
    #[test]
    fn resource_limits() {
        let ok = synthetic_ufw(2, 0x1000, 0x1000);
        assert_eq!(parse_ufw(&ok).unwrap().entries.len(), 2);
        let many = synthetic_ufw(MAX_ENTRIES as u16 + 1, 0, 64 + 80 * (MAX_ENTRIES + 1));
        assert!(matches!(
            parse_ufw(&many),
            Err(crate::JieliError::ResourceLimit(_))
        ));
        // 40 overlapping 1 MiB entries in a 1 MiB file: 40 MiB of CRC work.
        let overlapping = synthetic_ufw(40, 1 << 20, 1 << 20);
        assert!(matches!(
            parse_ufw(&overlapping),
            Err(crate::JieliError::ResourceLimit(_))
        ));
        assert!(matches!(
            inspect_ufw(&overlapping),
            Err(crate::JieliError::ResourceLimit(_))
        ));
    }
    #[test]
    fn offline_layout_validation() {
        let Some(data) = crate::fixtures::ufw("upgrade_device.ufw") else {
            return;
        };
        let p = prepare_ufw(&data, PreparationOptions::default()).unwrap();
        assert!(p.selectable().all(|v| p.validate_offline(v).is_ok()));
        // An image too small for the planner is rejected before any device I/O.
        let mut small = p.clone();
        for v in &mut small.variants {
            v.data.truncate(0x1000);
        }
        let v = small.selectable().next().unwrap();
        assert!(matches!(
            small.validate_offline(v),
            Err(crate::JieliError::Layout(_))
        ));
    }
}
