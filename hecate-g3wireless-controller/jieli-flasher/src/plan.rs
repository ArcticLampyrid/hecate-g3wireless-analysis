//! Official success-path planner and one-session UBOOT programmer.
//! No erase/write/reset retry, no implicit reset on failure, no model transport.
//! Inspect-only still uploads/executes RAM; it never programs or resets flash.
use crate::{
    codec::*,
    invalid, layout, le32,
    loaders::{lookup, Family},
    scsi::{random_bytes, read_inquiry, DataPhase, ScsiTransport},
    ufw::{self, ImageSelection, PreparedPackage, ProductIdentity, MAX_IMAGE_SIZE},
    JieliError, Result,
};
pub const SECTOR_SIZE: usize = 0x1000;
/// The `FC 0C` reset argument the official tool sends.
pub const RESET_ARGUMENT: u32 = 2000;

mod opcode {
    pub const RAM_WRITE: u16 = 0xfb06;
    pub const RAM_READ: u16 = 0xfd07;
    pub const RAM_EXECUTE: u16 = 0xfb08;
    pub const HANDSHAKE: u16 = 0xf501;
    pub const ERASE_SECTOR: u16 = 0xfb01;
    pub const ERASE_BLOCK_256: u16 = 0xfb42;
    pub const WRITE: u16 = 0xfb04;
    pub const VERIFY_CRC: u16 = 0xfc13;
    pub const RESET: u16 = 0xfc0c;
    pub const FLASH_QUERY: u16 = 0xfc0a;
    pub const TRANSFER_LIMIT: u16 = 0xfc14;
    pub const PRODUCT_CONFIG: u16 = 0xfc85;
    pub const PRODUCT_RECORD: u16 = 0xfc86;
}

/// One planned flash step. Each variant carries exactly the operands its
/// opcode uses, so a write without data or a CRC check without an expected
/// value cannot be expressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlashOp {
    /// `FB 01`: erase the 4 KiB sector at `address`.
    EraseSector { address: u32 },
    /// `FB 42`: erase the 256-byte block at `address` (tail of an extended erase).
    EraseBlock256 { address: u32 },
    /// `FB 04`: program `data`. The runner splits it into transfer-limit
    /// chunks, each with its own payload CRC in the CDB.
    Write { address: u32, data: Vec<u8> },
    /// `FC 13`: the CRC of `length` flash bytes at `address` must equal `expected_crc`.
    VerifyCrc {
        address: u32,
        length: u16,
        expected_crc: u16,
    },
    /// `FC 0C`: request the device reset.
    Reset { arg: u32 },
}
impl FlashOp {
    pub fn opcode(&self) -> u16 {
        match self {
            Self::EraseSector { .. } => opcode::ERASE_SECTOR,
            Self::EraseBlock256 { .. } => opcode::ERASE_BLOCK_256,
            Self::Write { .. } => opcode::WRITE,
            Self::VerifyCrc { .. } => opcode::VERIFY_CRC,
            Self::Reset { .. } => opcode::RESET,
        }
    }
    /// The flash address the operation touches (none for a reset).
    pub fn address(&self) -> Option<u32> {
        match self {
            Self::EraseSector { address }
            | Self::EraseBlock256 { address }
            | Self::Write { address, .. }
            | Self::VerifyCrc { address, .. } => Some(*address),
            Self::Reset { .. } => None,
        }
    }
}
fn verify(address: u32, expected: &[u8]) -> FlashOp {
    FlashOp::VerifyCrc {
        address,
        length: expected.len() as u16,
        expected_crc: crc16(expected),
    }
}
/// Erase a 4 KiB sector or 256-byte block and check that it reads blank.
fn erase(ops: &mut Vec<FlashOp>, address: u32, size: usize) {
    debug_assert!(size == SECTOR_SIZE || size == 256);
    ops.push(if size == 256 {
        FlashOp::EraseBlock256 { address }
    } else {
        FlashOp::EraseSector { address }
    });
    ops.push(verify(address, &[0xff; SECTOR_SIZE][..size]));
}
fn write(ops: &mut Vec<FlashOp>, address: u32, data: &[u8]) {
    ops.push(FlashOp::Write {
        address,
        data: data.to_vec(),
    });
}
/// Planner geometry for a prepared image at EOFFSET `offset`. Offline package
/// preparation applies the same check to every selectable image.
pub fn validate_image_geometry(len: usize, offset: u32) -> Result<()> {
    if !(2 * SECTOR_SIZE..=MAX_IMAGE_SIZE).contains(&len) || !len.is_multiple_of(256) {
        return Err(layout(format!(
            "prepared image of {len} bytes must be 256-byte aligned, 8 KiB..4 MiB"
        )));
    }
    if ![0, 0x1000, 0x10000].contains(&offset) || offset as usize + 64 > len {
        return Err(layout(format!(
            "unsupported/out-of-image EOFFSET {offset:#x}"
        )));
    }
    Ok(())
}
/// Flash operations use prepared physical offsets. Writes are split at execution
/// into min(device limit,4096) 16-byte-aligned chunks.
pub fn build_flash_plan(
    image: &[u8],
    offset: u32,
    family: &Family,
    erase_end: u32,
    include_reset: bool,
) -> Result<Vec<FlashOp>> {
    validate_image_geometry(image.len(), offset)?;
    if erase_end < image.len() as u32
        || erase_end > MAX_IMAGE_SIZE as u32
        || !erase_end.is_multiple_of(256)
    {
        return Err(layout(
            "erase extent must cover image within aligned planner bounds",
        ));
    }
    let mut ops = Vec::new();
    let staging = if offset == 0 { SECTOR_SIZE as u32 } else { 0 };
    erase(&mut ops, staging, SECTOR_SIZE);
    if offset == 0 && family.stage_size != 0 {
        let end = family
            .stage_offset
            .checked_add(family.stage_size)
            .ok_or_else(|| layout("staging metadata overflow"))?;
        let data = image
            .get(family.stage_offset..end)
            .ok_or_else(|| layout("staging metadata outside image"))?;
        write(&mut ops, (SECTOR_SIZE + family.stage_offset) as u32, data);
    }
    let header = &image[offset as usize..offset as usize + 64];
    write(&mut ops, staging, header);
    ops.push(verify(staging, header));
    erase(&mut ops, offset, SECTOR_SIZE);
    let mut address = 2 * SECTOR_SIZE as u32;
    while address < erase_end {
        let size = if erase_end - address < SECTOR_SIZE as u32 {
            256
        } else {
            SECTOR_SIZE
        };
        erase(&mut ops, address, size);
        address += size as u32;
    }
    let full_end = image.len() / SECTOR_SIZE * SECTOR_SIZE;
    if full_end < image.len() {
        write(&mut ops, full_end as u32, &image[full_end..]);
    }
    for address in (2 * SECTOR_SIZE..full_end).step_by(SECTOR_SIZE).rev() {
        write(
            &mut ops,
            address as u32,
            &image[address..address + SECTOR_SIZE],
        );
    }
    let final_sectors = if offset == 0 {
        [0, SECTOR_SIZE]
    } else {
        [SECTOR_SIZE, 0]
    };
    for address in final_sectors {
        erase(&mut ops, address as u32, SECTOR_SIZE);
        write(
            &mut ops,
            address as u32,
            &image[address..address + SECTOR_SIZE],
        );
    }
    for address in (0..image.len()).step_by(SECTOR_SIZE) {
        let data = &image[address..(address + SECTOR_SIZE).min(image.len())];
        ops.push(verify(address as u32, data));
    }
    if include_reset {
        ops.push(FlashOp::Reset {
            arg: RESET_ARGUMENT,
        });
    }
    Ok(ops)
}
#[derive(Clone, Debug, Default)]
pub struct FlashOptions {
    pub inspect_only: bool,
    pub erase_extend: bool,
    pub download_only: bool,
    /// Explicit product constraints, checked on the existing FC86 session.
    pub expected_vid: Option<u16>,
    pub expected_pid: Option<u16>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashPhase {
    Discover,
    RamUpload,
    RamReadback,
    RamExecute,
    Handshake,
    ProductCheck,
    Plan,
    Program,
    Reset,
    Complete,
}
#[derive(Clone, Debug)]
pub struct FlashProgress {
    pub phase: FlashPhase,
    pub completed: usize,
    pub total: usize,
    pub address: Option<u32>,
}
fn progress(
    f: &mut impl FnMut(FlashProgress),
    phase: FlashPhase,
    completed: usize,
    total: usize,
    address: Option<u32>,
) {
    f(FlashProgress {
        phase,
        completed,
        total,
        address,
    });
}
#[derive(Clone, Debug, Default)]
pub struct FlashReport {
    pub family: String,
    pub jedec: u32,
    pub ram_base: u32,
    pub transfer_limit: usize,
    pub selection: Option<ImageSelection>,
    pub identity: Option<ProductIdentity>,
    pub ram_writes: usize,
    pub ram_reads: usize,
    pub flash_operations: usize,
    pub erase_bytes: u32,
    pub image_bytes: usize,
    pub opaque_crc_valid: bool,
    pub opaque_verified: bool,
    pub flash_verified: bool,
    pub reset_requested: bool,
    pub reset_acknowledged: bool,
    pub reset_disconnected: bool,
}
/// One exchange whose reply must have exactly the requested input length
/// (and no data for an output or no-data phase).
fn exact_exchange(
    transport: &mut dyn ScsiTransport,
    cdb: &Cdb,
    data: DataPhase<'_>,
) -> Result<Vec<u8>> {
    let expected = match data {
        DataPhase::In(n) => n,
        DataPhase::None | DataPhase::Out(_) => 0,
    };
    let reply = transport.exchange(cdb, data)?;
    if reply.len() != expected {
        return Err(invalid(format!(
            "vendor response length {}, expected {expected}",
            reply.len()
        )));
    }
    Ok(reply)
}
/// A plain (pre-session) RAM-loader CDB with a random tail byte.
fn ram_cdb(command: u16, address: u32, size: u16, crc: u16) -> Result<Cdb> {
    let mut cdb = build_cdb(command, address, size, crc);
    random_bytes(&mut cdb[15..])?;
    Ok(cdb)
}
/// The encrypted session after the handshake.
struct Runner<'a> {
    transport: &'a mut dyn ScsiTransport,
    session: Session,
    sequence: u32,
    transfer_limit: usize,
}
impl Runner<'_> {
    /// Sequence, encode and send `plain`. An output payload is AES-coded at
    /// `payload_base`; the reply is decoded at base 0.
    fn exchange(
        &mut self,
        mut plain: Cdb,
        data: DataPhase<'_>,
        payload_base: u32,
    ) -> Result<Vec<u8>> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| invalid("CDB sequence overflow"))?;
        plain[11..15].copy_from_slice(&self.sequence.to_be_bytes());
        let encoded;
        let data = match data {
            DataPhase::Out(payload) => {
                encoded = encode_code_payload(payload, &self.session, payload_base)?;
                DataPhase::Out(&encoded)
            }
            other => other,
        };
        let reply = exact_exchange(self.transport, &encode_cdb(&plain), data)?;
        decode_code_payload(&reply, &self.session, 0)
    }
    /// A command answered by a 16-byte reply that echoes the opcode.
    fn command(&mut self, command: u16, address: u32, size: u16) -> Result<Vec<u8>> {
        let reply = self.exchange(build_cdb(command, address, size, 0), DataPhase::In(16), 0)?;
        if reply[..2] != command.to_be_bytes() {
            return Err(invalid(format!("reply echo mismatch for {command:04x}")));
        }
        Ok(reply)
    }
    fn execute(&mut self, op: &FlashOp) -> Result<()> {
        match op {
            FlashOp::EraseSector { address } | FlashOp::EraseBlock256 { address } => {
                self.command(op.opcode(), *address, 0).map(drop)
            }
            FlashOp::Write { address, data } => {
                for (i, chunk) in data.chunks(self.transfer_limit).enumerate() {
                    let address = address + (i * self.transfer_limit) as u32;
                    let cdb = build_cdb(opcode::WRITE, address, chunk.len() as u16, crc16(chunk));
                    self.exchange(cdb, DataPhase::Out(chunk), address)?;
                }
                Ok(())
            }
            FlashOp::VerifyCrc {
                address,
                length,
                expected_crc,
            } => {
                let reply = self.command(opcode::VERIFY_CRC, *address, *length)?;
                let actual = u16::from_be_bytes([reply[2], reply[3]]);
                if actual != *expected_crc {
                    return Err(JieliError::CrcMismatch {
                        address: *address,
                        actual,
                        expected: *expected_crc,
                    });
                }
                Ok(())
            }
            FlashOp::Reset { arg } => self.command(opcode::RESET, *arg, 0).map(drop),
        }
    }
}
fn check_identity(
    record: &[u8],
    family: &Family,
    options: &FlashOptions,
) -> Result<Option<ProductIdentity>> {
    let identity = ufw::product_identity(record, family);
    if options.expected_vid.is_none() && options.expected_pid.is_none() {
        return Ok(identity.ok());
    }
    let identity = identity?;
    for (field, actual, expected) in [
        ("VID", &identity.vid, options.expected_vid),
        ("PID", &identity.pid, options.expected_pid),
    ] {
        if let Some(expected) = expected {
            if actual.is_empty()
                || actual.len() > 4
                || !actual.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(invalid(format!(
                    "product {field} {actual:?} is not a 16-bit hexadecimal ID"
                )));
            }
            let actual =
                u16::from_str_radix(actual, 16).map_err(|_| invalid("invalid product ID"))?;
            if actual != expected {
                return Err(JieliError::ProductMismatch {
                    field,
                    actual,
                    expected,
                });
            }
        }
    }
    Ok(Some(identity))
}
pub fn extended_erase_end(
    query: &[u8],
    image_size: usize,
    family: &Family,
    alignment: u32,
) -> Result<u32> {
    if query.len() != 16 || ![3, 0x16].contains(&query[2]) || !(16..=22).contains(&query[4]) {
        return Err(invalid(
            "extended erase requires supported SPI NOR geometry",
        ));
    }
    let mut capacity = 1u32 << query[4];
    if family.capacity_reserves_alignment {
        capacity = capacity
            .checked_sub(alignment)
            .ok_or_else(|| layout(format!("{} capacity underflow", family.name)))?;
    }
    if capacity < image_size as u32 || capacity > MAX_IMAGE_SIZE as u32 {
        return Err(layout("extended erase extent outside image/planner bounds"));
    }
    Ok(capacity)
}
/// Execute the same protocol on physical or OS-visible synthetic USB/IP devices.
/// The caller owns target selection/authorization and normal-mode handoff.
/// No hardware is opened by this function; the supplied native transport does so.
///
/// A failure after the target family is accepted is returned as
/// [`JieliError::FlashFailure`]; [`JieliError::partial_report`] then tells how
/// far the session got (for example `flash_verified` before a failed reset).
pub fn flash_package(
    transport: &mut dyn ScsiTransport,
    pkg: &PreparedPackage,
    options: &FlashOptions,
    mut callback: impl FnMut(FlashProgress),
) -> Result<FlashReport> {
    progress(&mut callback, FlashPhase::Discover, 0, 1, None);
    let inquiry = read_inquiry(transport)?;
    if !inquiry.is_uboot() {
        return Err(invalid(format!(
            "storage product {:?} is not UBOOT1.00",
            inquiry.product
        )));
    }
    let family = lookup(&inquiry.family_name()?)?;
    if !family.accepts_chip(pkg.chip) {
        return Err(JieliError::FamilyMismatch {
            family: family.name,
            package_chip: pkg.chip,
        });
    }
    let mut report = FlashReport {
        family: family.name.into(),
        ram_base: family.ram_base,
        ..FlashReport::default()
    };
    match run_session(transport, pkg, options, family, &mut report, &mut callback) {
        Ok(()) => Ok(report),
        Err(error) => Err(JieliError::FlashFailure {
            error: Box::new(error),
            report: Box::new(report),
        }),
    }
}
/// Upload, read back and execute the RAM loader; returns the handshaken session.
fn start_loader<'a>(
    transport: &'a mut dyn ScsiTransport,
    pkg: &PreparedPackage,
    family: &Family,
    report: &mut FlashReport,
    callback: &mut impl FnMut(FlashProgress),
) -> Result<Runner<'a>> {
    let ram = pkg.ram_for_family(family);
    let count = ram.len() / 512;
    let chunks = || {
        ram.as_chunks::<512>()
            .0
            .iter()
            .enumerate()
            .map(|(i, chunk)| (family.ram_base + (i * 512) as u32, chunk))
    };
    for (i, (address, chunk)) in chunks().enumerate() {
        let cdb = ram_cdb(opcode::RAM_WRITE, address, 512, crc16(chunk))?;
        exact_exchange(transport, &cdb, DataPhase::Out(chunk))?;
        report.ram_writes += 1;
        progress(callback, FlashPhase::RamUpload, i + 1, count, Some(address));
    }
    for (i, (address, chunk)) in chunks().enumerate() {
        let cdb = ram_cdb(opcode::RAM_READ, address, 512, 0)?;
        if exact_exchange(transport, &cdb, DataPhase::In(512))? != chunk {
            return Err(JieliError::ReadbackMismatch { address });
        }
        report.ram_reads += 1;
        progress(
            callback,
            FlashPhase::RamReadback,
            i + 1,
            count,
            Some(address),
        );
    }
    progress(
        callback,
        FlashPhase::RamExecute,
        0,
        1,
        Some(family.ram_base),
    );
    let cdb = ram_cdb(opcode::RAM_EXECUTE, family.ram_base, 1, 0)?;
    exact_exchange(transport, &cdb, DataPhase::In(16))?;
    progress(callback, FlashPhase::Handshake, 0, 1, None);
    let mut host = [0; 8];
    random_bytes(&mut host)?;
    let mut handshake = build_cdb(opcode::HANDSHAKE, 0, 0, 0);
    handshake[2..10].copy_from_slice(&host);
    handshake[11..15].copy_from_slice(&1u32.to_be_bytes());
    let reply = exact_exchange(transport, &encode_cdb(&handshake), DataPhase::In(256))?;
    let device = decode_handshake_reply(&reply)?;
    Ok(Runner {
        transport,
        session: derive_session(&host, &device),
        sequence: 1,
        transfer_limit: 0,
    })
}
fn run_session(
    transport: &mut dyn ScsiTransport,
    pkg: &PreparedPackage,
    options: &FlashOptions,
    family: &Family,
    report: &mut FlashReport,
    callback: &mut impl FnMut(FlashProgress),
) -> Result<()> {
    let mut runner = start_loader(transport, pkg, family, report, callback)?;
    runner.command(opcode::FLASH_QUERY, 0, 0)?;
    let limits = runner.command(opcode::TRANSFER_LIMIT, 0, 0)?;
    let limit = u32::from_be_bytes(limits[2..6].try_into().unwrap());
    if limit < 16 {
        return Err(invalid("device transfer buffer too small"));
    }
    runner.transfer_limit = (limit as usize).min(SECTOR_SIZE) & !15;
    report.transfer_limit = runner.transfer_limit;
    progress(callback, FlashPhase::ProductCheck, 0, 1, None);
    let plain = |command| build_cdb(command, 0, 0, 0);
    runner.exchange(
        plain(opcode::PRODUCT_CONFIG),
        DataPhase::Out(&pkg.opaque),
        0,
    )?;
    let record = runner.exchange(plain(opcode::PRODUCT_RECORD), DataPhase::In(512), 0)?;
    ufw::validate_product_record(&record, family)?;
    report.opaque_crc_valid = true;
    report.identity = check_identity(&record, family, options)?;
    let query = runner.command(opcode::FLASH_QUERY, 0, 0)?;
    report.jedec = le32(&query[4..]);
    progress(callback, FlashPhase::Plan, 0, 1, None);
    let (image, selection) = pkg.select_image(&record, family, report.jedec)?;
    let erase_end = if options.erase_extend {
        extended_erase_end(&query, image.len(), family, selection.device_alignment)?
    } else {
        image.len() as u32
    };
    let ops = build_flash_plan(
        &image,
        selection.eoffset,
        family,
        erase_end,
        !options.download_only,
    )?;
    report.image_bytes = image.len();
    report.erase_bytes = erase_end;
    report.selection = Some(selection);
    if options.inspect_only {
        progress(callback, FlashPhase::Complete, 1, 1, None);
        return Ok(());
    }
    let total = ops.len();
    for (i, op) in ops.iter().enumerate() {
        let reset = matches!(op, FlashOp::Reset { .. });
        if reset {
            // Every CRC check precedes the reset in the plan.
            report.flash_verified = true;
            report.reset_requested = true;
        }
        let phase = if reset {
            FlashPhase::Reset
        } else {
            FlashPhase::Program
        };
        progress(callback, phase, i, total, op.address());
        match runner.execute(op) {
            Ok(()) => {
                report.flash_operations += 1;
                report.reset_acknowledged |= reset;
            }
            Err(e) if reset && runner.transport.is_reset_disconnect(&e) => {
                report.reset_disconnected = true;
                break;
            }
            Err(e) => return Err(e),
        }
    }
    report.flash_verified = true;
    progress(callback, FlashPhase::Complete, total, total, None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ufw::{prepare_ufw, PreparationOptions};
    #[test]
    fn plans_stage_and_commit_last() {
        for family in &crate::loaders::CATALOG {
            for offset in [0, 0x1000, 0x10000] {
                let image = vec![0x42; 0x12300];
                let ops =
                    build_flash_plan(&image, offset, family, image.len() as u32, true).unwrap();
                assert_eq!(
                    ops[0],
                    FlashOp::EraseSector {
                        address: if offset == 0 { 0x1000 } else { 0 }
                    }
                );
                assert_eq!(ops.last(), Some(&FlashOp::Reset { arg: 2000 }));
                let writes: Vec<_> = ops
                    .iter()
                    .filter(|o| matches!(o, FlashOp::Write { .. }))
                    .collect();
                let end = writes.len();
                assert_eq!(
                    [writes[end - 2].address(), writes[end - 1].address()],
                    if offset == 0 {
                        [Some(0), Some(0x1000)]
                    } else {
                        [Some(0x1000), Some(0)]
                    }
                );
                for pair in ops.windows(2) {
                    if let FlashOp::EraseSector { address } | FlashOp::EraseBlock256 { address } =
                        pair[0]
                    {
                        let FlashOp::VerifyCrc {
                            address: checked,
                            length,
                            expected_crc,
                        } = pair[1]
                        else {
                            panic!("erase without blank check");
                        };
                        assert_eq!(checked, address);
                        assert_eq!(expected_crc, crc16(&vec![0xff; length as usize]));
                    }
                }
            }
        }
    }
    #[test]
    fn reject_invalid_plan_geometry() {
        let f = lookup("br28").unwrap();
        for n in [0, 4096, 8193, MAX_IMAGE_SIZE + 256] {
            assert!(build_flash_plan(&vec![0; n], 0, f, n as u32, true).is_err());
        }
        assert!(build_flash_plan(&[0; 8192], 0x10000, f, 8192, true).is_err());
        assert!(build_flash_plan(&[0; 8192], 0, f, 4096, true).is_err());
    }
    fn record(alignment: u8) -> Vec<u8> {
        let mut response = vec![0; 512];
        let mut h = [0u8; 32];
        h[13] = alignment;
        let c = crc16(&h[2..]);
        h[..2].copy_from_slice(&c.to_le_bytes());
        response[4..36].copy_from_slice(&xor_stream(&h, 0xffff));
        let c = crc16(&response[2..0xc4]);
        response[..2].copy_from_slice(&c.to_le_bytes());
        response
    }
    /// Unit-only emulator: native USB/IP acceptance must use the native transport.
    struct Fixture {
        ram: Vec<u8>,
        flash: Vec<u8>,
        session: Option<Session>,
        sequence: u32,
        record: Vec<u8>,
        writes: usize,
        reset: bool,
        corrupt_read: bool,
        fail_write: bool,
        /// Error returned for `FC 0C` instead of acknowledging the reset.
        reset_error: Option<fn() -> JieliError>,
    }
    impl Fixture {
        fn new(alignment: u8) -> Self {
            Self {
                ram: vec![0; 65536],
                flash: vec![0; MAX_IMAGE_SIZE],
                session: None,
                sequence: 0,
                record: record(alignment),
                writes: 0,
                reset: false,
                corrupt_read: false,
                fail_write: false,
                reset_error: None,
            }
        }
    }
    impl ScsiTransport for Fixture {
        fn exchange(&mut self, raw: &[u8], data: DataPhase<'_>) -> Result<Vec<u8>> {
            let (out, n) = match data {
                DataPhase::None => (&[][..], 0),
                DataPhase::Out(out) => (out, 0),
                DataPhase::In(n) => (&[][..], n),
            };
            if raw == inquiry_cdb() {
                let mut data = vec![b' '; 36];
                data[8..12].copy_from_slice(b"BR28");
                data[16..25].copy_from_slice(b"UBOOT1.00");
                return Ok(data);
            }
            let raw: &Cdb = raw.try_into().unwrap();
            if self.session.is_none()
                && [(0xfb, 6), (0xfd, 7), (0xfb, 8)].contains(&(raw[0], raw[1]))
            {
                let c = cdb_fields(raw);
                let off = (c.address - 0x120000) as usize;
                match c.command {
                    0xfb06 => {
                        assert_eq!(c.crc, crc16(out));
                        self.ram[off..off + out.len()].copy_from_slice(out);
                        return Ok(Vec::new());
                    }
                    0xfd07 => {
                        let mut d = self.ram[off..off + n].to_vec();
                        if self.corrupt_read {
                            d[0] ^= 1;
                        }
                        return Ok(d);
                    }
                    0xfb08 => return Ok(vec![0; 16]),
                    _ => unreachable!(),
                }
            }
            let plain = decode_cdb(raw)?;
            let c = cdb_fields(&plain);
            assert_eq!(c.sequence, self.sequence + 1);
            self.sequence = c.sequence;
            if c.command == 0xf501 {
                let host = plain[2..10].try_into().unwrap();
                let (reply, s) = handshake_response(&host, b"testdev!");
                self.session = Some(s);
                return Ok(reply);
            }
            let s = self.session.as_ref().unwrap();
            let data =
                decode_code_payload(out, s, if c.command == 0xfb04 { c.address } else { 0 })?;
            let mut reply = vec![0; n];
            if n >= 2 {
                reply[..2].copy_from_slice(&c.command.to_be_bytes());
            }
            match c.command {
                0xfc0a => {
                    reply[2] = 3;
                    reply[4..8].copy_from_slice(&0xef4016u32.to_le_bytes());
                }
                0xfc14 => reply[2..6].copy_from_slice(&512u32.to_be_bytes()),
                0xfc85 => assert_eq!(data.len(), 256),
                0xfc86 => reply = self.record.clone(),
                0xfb01 | 0xfb42 => {
                    let size = if c.command == 0xfb01 { 4096 } else { 256 };
                    let off = c.address as usize;
                    self.flash[off..off + size].fill(255);
                }
                0xfb04 => {
                    if self.fail_write {
                        return Err(invalid("injected flash failure"));
                    }
                    self.writes += 1;
                    assert_eq!(crc16(&data), c.crc);
                    let off = c.address as usize;
                    for (dst, src) in self.flash[off..off + data.len()].iter_mut().zip(&data) {
                        assert_eq!(*dst & *src, *src);
                        *dst = *src;
                    }
                }
                0xfc13 => {
                    let off = c.address as usize;
                    let crc = crc16(&self.flash[off..off + c.size as usize]);
                    reply[2..4].copy_from_slice(&crc.to_be_bytes());
                }
                0xfc0c => {
                    assert_eq!(c.address, 2000);
                    if let Some(error) = self.reset_error {
                        return Err(error());
                    }
                    self.reset = true;
                }
                _ => return Err(invalid("unexpected fixture command")),
            }
            encode_code_payload(&reply, s, 0)
        }
        fn is_reset_disconnect(&self, error: &JieliError) -> bool {
            matches!(error, JieliError::Io(e) if e.kind() == std::io::ErrorKind::NotConnected)
        }
    }
    #[test]
    fn bundled_session_state_machine() {
        for (package, alignment, entry) in [
            ("upgrade_device.ufw", 16, "flash.bin"),
            ("upgrade_dongle.ufw", 1, "flash2.bin"),
        ] {
            let Some(data) = crate::fixtures::ufw(package) else {
                return;
            };
            let pkg = prepare_ufw(&data, PreparationOptions::default()).unwrap();
            let mut target = Fixture::new(alignment);
            let mut events = Vec::new();
            let report = flash_package(&mut target, &pkg, &FlashOptions::default(), |p| {
                events.push(p)
            })
            .unwrap();
            assert_eq!(report.selection.as_ref().unwrap().entry, entry);
            assert_eq!(report.ram_writes, 45);
            assert_eq!(report.ram_reads, 45);
            assert!(
                report.flash_verified
                    && report.reset_requested
                    && report.reset_acknowledged
                    && target.reset
            );
            assert!(!report.opaque_verified);
            assert!(report.opaque_crc_valid);
            let (image, _) = pkg
                .select_image(&target.record, lookup("br28").unwrap(), 0xef4016)
                .unwrap();
            assert_eq!(&target.flash[..image.len()], image);
            assert_eq!(events.last().unwrap().phase, FlashPhase::Complete);
        }
    }
    #[test]
    fn inspect_and_failure_never_reset() {
        let Some(data) = crate::fixtures::ufw("upgrade_dongle.ufw") else {
            return;
        };
        let pkg = prepare_ufw(&data, PreparationOptions::default()).unwrap();
        let mut target = Fixture::new(1);
        let r = flash_package(
            &mut target,
            &pkg,
            &FlashOptions {
                inspect_only: true,
                ..Default::default()
            },
            |_| {},
        )
        .unwrap();
        assert!(!r.flash_verified);
        assert_eq!(target.writes, 0);
        assert!(!target.reset);
        let mut target = Fixture::new(1);
        target.corrupt_read = true;
        let e = flash_package(&mut target, &pkg, &FlashOptions::default(), |_| {}).unwrap_err();
        assert!(matches!(e.cause(), JieliError::ReadbackMismatch { .. }));
        assert_eq!(e.partial_report().unwrap().ram_reads, 0);
        assert!(target.session.is_none());
        assert!(!target.reset);
        let mut target = Fixture::new(1);
        target.fail_write = true;
        let e = flash_package(&mut target, &pkg, &FlashOptions::default(), |_| {}).unwrap_err();
        let partial = e.partial_report().unwrap();
        assert!(!partial.flash_verified && !partial.reset_requested);
        assert_eq!(partial.ram_writes, 45);
        assert!(!target.reset);
        let mut target = Fixture::new(1);
        assert!(flash_package(
            &mut target,
            &pkg,
            &FlashOptions {
                expected_vid: Some(0x35bb),
                ..Default::default()
            },
            |_| {}
        )
        // The fixture record carries no VID string, so any VID constraint fails.
        .is_err_and(|e| e.partial_report().is_some_and(|r| r.identity.is_none())));
        assert_eq!(target.writes, 0);
        assert!(!target.reset);
    }
    #[test]
    fn reset_failure_preserves_verified_report() {
        let Some(data) = crate::fixtures::ufw("upgrade_dongle.ufw") else {
            return;
        };
        let pkg = prepare_ufw(&data, PreparationOptions::default()).unwrap();
        // A disconnect during the reset is the expected success path.
        let mut target = Fixture::new(1);
        target.reset_error = Some(|| std::io::Error::from(std::io::ErrorKind::NotConnected).into());
        let r = flash_package(&mut target, &pkg, &FlashOptions::default(), |_| {}).unwrap();
        assert!(r.flash_verified && r.reset_requested && r.reset_disconnected);
        assert!(!r.reset_acknowledged);
        // Any other reset failure is an error that still reports the verified image.
        let mut target = Fixture::new(1);
        target.reset_error = Some(|| invalid("injected reset failure"));
        let e = flash_package(&mut target, &pkg, &FlashOptions::default(), |_| {}).unwrap_err();
        let r = e.partial_report().unwrap();
        assert!(r.flash_verified && r.reset_requested && !r.reset_disconnected);
        assert!(e.to_string().contains("already programmed"));
        assert!(target.writes > 0);
    }
    #[test]
    fn rejects_foreign_family_before_upload() {
        let Some(data) = crate::fixtures::ufw("upgrade_dongle.ufw") else {
            return;
        };
        let mut pkg = prepare_ufw(&data, PreparationOptions::default()).unwrap();
        pkg.chip = 1;
        let mut target = Fixture::new(1);
        let e = flash_package(&mut target, &pkg, &FlashOptions::default(), |_| {}).unwrap_err();
        assert!(matches!(
            e,
            JieliError::FamilyMismatch {
                family: "br28",
                package_chip: 1
            }
        ));
        assert!(e.partial_report().is_none());
        assert!(target.ram.iter().all(|b| *b == 0));
    }
    #[test]
    fn no_reset_option_and_capacity() {
        let f = lookup("br28").unwrap();
        let image = vec![0; 8192];
        assert!(build_flash_plan(&image, 0, f, 8192, false)
            .unwrap()
            .iter()
            .all(|o| !matches!(o, FlashOp::Reset { .. })));
        let mut query = [0; 16];
        query[2] = 3;
        query[4] = 22;
        assert_eq!(
            extended_erase_end(&query, 8192, f, 4096).unwrap(),
            4 * 1024 * 1024
        );
        query[4] = 23;
        assert!(extended_erase_end(&query, 8192, f, 4096).is_err());
    }
}
