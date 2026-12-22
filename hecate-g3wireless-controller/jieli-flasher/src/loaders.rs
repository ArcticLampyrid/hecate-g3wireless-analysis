//! Exact 17-family RAM loader catalog; no caller-supplied replacement loaders.
//! Family-specific protocol differences are declared as data on [`Family`].
use crate::{invalid, Result};

/// Layout of the loader's `FC 86` product record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordFormat {
    /// CRC over bytes `2..0xC4`; XOR-coded product headers at `0x04`, `0x44`
    /// and `0x84` give the alignment and the raw VID/PID strings.
    Headers,
    /// BR21: CRC over bytes `2..0x104`; a `pdc:` block at `0xC4` or `0xE4`
    /// fixes 4 KiB alignment and carries the PID, otherwise as [`Self::Headers`].
    PdcBlock,
    /// BR22: always 4 KiB alignment; XOR-coded `vid:`/`pid:` blocks at `0x44`
    /// or `0x84` carry the identity, otherwise as [`Self::Headers`].
    XorVidPid,
}
#[derive(Clone, Copy, Debug)]
pub struct Family {
    pub name: &'static str,
    /// Package CPU discriminator of the family.
    pub chip: u8,
    /// Further package CPU discriminators the family's loader accepts.
    pub extra_chip_ids: &'static [u8],
    pub ram_base: u32,
    /// Image bytes `stage_offset..stage_offset + stage_size` are also staged at
    /// `0x1000 + stage_offset` for EOFFSET 0 (empty when `stage_size` is 0).
    pub stage_offset: usize,
    pub stage_size: usize,
    pub record: RecordFormat,
    /// An extended erase stops one device-alignment unit below NOR capacity.
    pub capacity_reserves_alignment: bool,
    pub payload: &'static [u8],
}
impl Family {
    pub fn accepts_chip(&self, chip: u8) -> bool {
        chip == self.chip || self.extra_chip_ids.contains(&chip)
    }
}
/// A family with the common defaults: no extra CPU tags, no staging copy,
/// header-format `FC 86` record and full-capacity extended erase.
const fn family(name: &'static str, chip: u8, ram_base: u32, payload: &'static [u8]) -> Family {
    Family {
        name,
        chip,
        extra_chip_ids: &[],
        ram_base,
        stage_offset: 0,
        stage_size: 0,
        record: RecordFormat::Headers,
        capacity_reserves_alignment: false,
        payload,
    }
}
pub static CATALOG: [Family; 17] = [
    Family {
        stage_offset: 0x80,
        stage_size: 0x20,
        record: RecordFormat::PdcBlock,
        ..family(
            "br21",
            5,
            0x2000,
            include_bytes!("../resources/loaders/br21.bin"),
        )
    },
    Family {
        extra_chip_ids: &[0],
        stage_offset: 0xa0,
        stage_size: 0x40,
        record: RecordFormat::XorVidPid,
        capacity_reserves_alignment: true,
        ..family(
            "br22",
            1,
            0x2000,
            include_bytes!("../resources/loaders/br22.bin"),
        )
    },
    family(
        "br23",
        2,
        0x12000,
        include_bytes!("../resources/loaders/br23.bin"),
    ),
    family(
        "br25",
        3,
        0x12000,
        include_bytes!("../resources/loaders/br25.bin"),
    ),
    family(
        "br27",
        18,
        0x120000,
        include_bytes!("../resources/loaders/br27.bin"),
    ),
    family(
        "br28",
        9,
        0x120000,
        include_bytes!("../resources/loaders/br28.bin"),
    ),
    family(
        "br29",
        20,
        0x102000,
        include_bytes!("../resources/loaders/br29.bin"),
    ),
    family(
        "br30",
        6,
        0x2000,
        include_bytes!("../resources/loaders/br30.bin"),
    ),
    family(
        "br36",
        12,
        0x20000,
        include_bytes!("../resources/loaders/br36.bin"),
    ),
    family(
        "br50",
        22,
        0x112000,
        include_bytes!("../resources/loaders/br50.bin"),
    ),
    family(
        "bd19",
        11,
        0x2000,
        include_bytes!("../resources/loaders/bd19.bin"),
    ),
    family(
        "bd29",
        7,
        0x2000,
        include_bytes!("../resources/loaders/bd29.bin"),
    ),
    family(
        "bd47",
        29,
        0x3f31000,
        include_bytes!("../resources/loaders/bd47.bin"),
    ),
    family(
        "bd49",
        23,
        0x3f01400,
        include_bytes!("../resources/loaders/bd49.bin"),
    ),
    family(
        "wl80",
        14,
        0x1c02000,
        include_bytes!("../resources/loaders/wl80.bin"),
    ),
    family(
        "wl82",
        16,
        0x1c02000,
        include_bytes!("../resources/loaders/wl82.bin"),
    ),
    family(
        "wl83",
        27,
        0x103000,
        include_bytes!("../resources/loaders/wl83.bin"),
    ),
];
pub fn lookup(name: &str) -> Result<&'static Family> {
    CATALOG
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| invalid(format!("no embedded loader for family {name:?}")))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_matches_extracted_resources() {
        let sizes = [
            17188, 26304, 21504, 21504, 28160, 22528, 26624, 20992, 20480, 36352, 22528, 19968,
            23552, 28160, 20480, 30208, 33792,
        ];
        for (f, size) in CATALOG.iter().zip(sizes) {
            assert_eq!(f.payload.len(), size, "{}", f.name);
            assert!(f.accepts_chip(f.chip));
            assert!(!f.accepts_chip(255));
            assert_eq!(lookup(&f.name.to_uppercase()).unwrap().ram_base, f.ram_base);
        }
        assert!(lookup("BR22").unwrap().accepts_chip(0));
        assert!(lookup("BR99").is_err());
        assert_eq!(CATALOG.iter().filter(|f| f.stage_size != 0).count(), 2);
        assert_eq!(
            CATALOG
                .iter()
                .filter(|f| f.capacity_reserves_alignment || f.record != RecordFormat::Headers)
                .map(|f| f.name)
                .collect::<Vec<_>>(),
            ["br21", "br22"]
        );
    }
}
