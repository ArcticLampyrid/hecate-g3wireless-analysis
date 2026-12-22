//! Byte-exact port of jieli-flasher/protocol/codec.go.
//! Jieli CRC16 uses initial ZERO (CRC-16/XMODEM), not CCITT-FALSE.
//! The handshake is AES(seed) then XORStream(0x192c); there is no bit reversal.
use crate::{invalid, Result};

fn crc16_with_seed(data: &[u8], mut crc: u16) -> u16 {
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}
pub fn crc16(data: &[u8]) -> u16 {
    crc16_with_seed(data, 0)
}
pub fn crc16_ccitt_false(data: &[u8]) -> u16 {
    crc16_with_seed(data, 0xffff)
}
pub fn crc8_jieli(data: &[u8]) -> u8 {
    let mut crc = 0;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x8c
            } else {
                crc >> 1
            };
        }
    }
    crc
}
pub fn xor_stream(data: &[u8], mut key: u16) -> Vec<u8> {
    data.iter()
        .map(|&b| {
            let value = b ^ key as u8;
            key = if key & 0x8000 != 0 {
                (key << 1) ^ 0x1021
            } else {
                key << 1
            };
            value
        })
        .collect()
}
fn tail_seed(t: u8) -> u16 {
    ((t as u16) << 8) | (t ^ 255) as u16
}

pub type Cdb = [u8; 16];
/// Generic builder supports the complete FB/FC/FD/F5 command space.
/// Size and address are BE, except the FB06 payload CRC, which is LE.
pub fn build_cdb(command: u16, address: u32, size: u16, crc: u16) -> Cdb {
    let mut c = [0; 16];
    c[..2].copy_from_slice(&command.to_be_bytes());
    c[2..6].copy_from_slice(&address.to_be_bytes());
    c[6..8].copy_from_slice(&size.to_be_bytes());
    let checksum = if command == 0xfb06 {
        crc.to_le_bytes()
    } else {
        crc.to_be_bytes()
    };
    c[9..11].copy_from_slice(&checksum);
    c
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CdbFields {
    pub command: u16,
    pub address: u32,
    pub size: u16,
    pub crc: u16,
    pub sequence: u32,
}
pub fn cdb_fields(c: &Cdb) -> CdbFields {
    let command = u16::from_be_bytes([c[0], c[1]]);
    CdbFields {
        command,
        address: u32::from_be_bytes(c[2..6].try_into().unwrap()),
        size: u16::from_be_bytes([c[6], c[7]]),
        crc: if command == 0xfb06 {
            u16::from_le_bytes([c[9], c[10]])
        } else {
            u16::from_be_bytes([c[9], c[10]])
        },
        sequence: u32::from_be_bytes(c[11..15].try_into().unwrap()),
    }
}
/// Standard 6-byte INQUIRY (`12 00 00 00 24 00`) for the 36-byte identity.
pub fn inquiry_cdb() -> [u8; 6] {
    [0x12, 0, 0, 0, 36, 0]
}
pub fn encode_cdb(plain: &Cdb) -> Cdb {
    let mut result = *plain;
    let t = crc8_jieli(&plain[..15]);
    result[1..15].copy_from_slice(&xor_stream(&plain[1..15], tail_seed(t)));
    result[15] = t;
    result
}
pub fn decode_cdb(raw: &Cdb) -> Result<Cdb> {
    let mut result = *raw;
    result[1..15].copy_from_slice(&xor_stream(&raw[1..15], tail_seed(raw[15])));
    if crc8_jieli(&result[..15]) != raw[15] {
        return Err(invalid("vendor CDB CRC8 mismatch"));
    }
    Ok(result)
}

// Small self-contained AES-128 ECB primitive. Table lookups are not constant time;
// this interoperates with a legacy public-keyed loader, not a secret-key service.
const fn mul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = if a & 0x80 != 0 {
            (a << 1) ^ 0x1b
        } else {
            a << 1
        };
        b >>= 1;
    }
    r
}
const fn sbox_value(a: u8) -> u8 {
    let mut p = 1;
    let mut base = a;
    let mut n = 254;
    while n != 0 {
        if n & 1 != 0 {
            p = mul(p, base);
        }
        base = mul(base, base);
        n >>= 1;
    }
    p ^ p.rotate_left(1) ^ p.rotate_left(2) ^ p.rotate_left(3) ^ p.rotate_left(4) ^ 0x63
}
const fn sboxes() -> ([u8; 256], [u8; 256]) {
    let mut s = [0; 256];
    let mut inv = [0; 256];
    let mut i = 0;
    while i < 256 {
        s[i] = sbox_value(i as u8);
        inv[s[i] as usize] = i as u8;
        i += 1;
    }
    (s, inv)
}
const SBOX: [u8; 256] = sboxes().0;
const INV_SBOX: [u8; 256] = sboxes().1;
#[derive(Clone)]
pub struct Aes128 {
    keys: [u8; 176],
}
impl Aes128 {
    pub fn new(key: &[u8; 16]) -> Self {
        let mut keys = [0; 176];
        keys[..16].copy_from_slice(key);
        let mut rcon = 1;
        for word in 4..44 {
            let mut t: [u8; 4] = keys[(word - 1) * 4..word * 4].try_into().unwrap();
            if word % 4 == 0 {
                t.rotate_left(1);
                for b in &mut t {
                    *b = SBOX[*b as usize];
                }
                t[0] ^= rcon;
                rcon = mul(rcon, 2);
            }
            for i in 0..4 {
                keys[word * 4 + i] = keys[(word - 4) * 4 + i] ^ t[i];
            }
        }
        Self { keys }
    }
    fn add_key(&self, block: &mut [u8; 16], round: usize) {
        for (i, b) in block.iter_mut().enumerate() {
            *b ^= self.keys[round * 16 + i];
        }
    }
    pub fn encrypt_block(&self, input: &[u8; 16]) -> [u8; 16] {
        let mut s = *input;
        self.add_key(&mut s, 0);
        for round in 1..=10 {
            for b in &mut s {
                *b = SBOX[*b as usize];
            }
            shift_rows(&mut s, false);
            if round != 10 {
                mix_columns(&mut s, false);
            }
            self.add_key(&mut s, round);
        }
        s
    }
    pub fn decrypt_block(&self, input: &[u8; 16]) -> [u8; 16] {
        let mut s = *input;
        self.add_key(&mut s, 10);
        for round in (0..10).rev() {
            shift_rows(&mut s, true);
            for b in &mut s {
                *b = INV_SBOX[*b as usize];
            }
            self.add_key(&mut s, round);
            if round != 0 {
                mix_columns(&mut s, true);
            }
        }
        s
    }
}
fn shift_rows(s: &mut [u8; 16], inverse: bool) {
    let old = *s;
    for row in 0..4 {
        for col in 0..4 {
            let source = if inverse {
                (col + 4 - row) % 4
            } else {
                (col + row) % 4
            };
            s[row + 4 * col] = old[row + 4 * source];
        }
    }
}
fn mix_columns(s: &mut [u8; 16], inverse: bool) {
    let factors = if inverse {
        [14, 11, 13, 9]
    } else {
        [2, 3, 1, 1]
    };
    for col in s.as_chunks_mut::<4>().0 {
        let old = *col;
        for row in 0..4 {
            col[row] = (0..4).fold(0, |v, k| v ^ mul(old[k], factors[(k + 4 - row) % 4]));
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub key: [u8; 16],
    pub seed_crc: u16,
}
pub fn derive_session(host: &[u8; 8], device: &[u8; 8]) -> Session {
    let mut seed = [0; 16];
    seed[..8].copy_from_slice(host);
    seed[8..].copy_from_slice(device);
    let encrypted = Aes128::new(b"jielikeji2010ipo").encrypt_block(&seed);
    Session {
        key: xor_stream(&encrypted, 0x192c).try_into().unwrap(),
        seed_crc: crc16(&seed),
    }
}
/// Synthetic reply encoder also used to test the same handshake as the Go codec.
pub fn handshake_response(host: &[u8; 8], device: &[u8; 8]) -> (Vec<u8>, Session) {
    let mut plain = [0; 256];
    plain[..2].copy_from_slice(&[0xf5, 1]);
    plain[128..136].copy_from_slice(device);
    let t = crc8_jieli(&plain[..255]);
    let mut reply = xor_stream(&plain[..255], tail_seed(t));
    reply.push(t);
    (reply, derive_session(host, device))
}
pub fn decode_handshake_reply(reply: &[u8]) -> Result<[u8; 8]> {
    if reply.len() != 256 {
        return Err(invalid("handshake reply must be 256 bytes"));
    }
    let plain = xor_stream(&reply[..255], tail_seed(reply[255]));
    if plain[..2] != [0xf5, 1] {
        return Err(invalid("handshake reply header mismatch"));
    }
    Ok(plain[128..136].try_into().unwrap())
}
pub fn block_iv(offset: u32) -> [u8; 16] {
    let mut result = [0; 16];
    let mut v = offset;
    for word in result.as_chunks_mut::<4>().0 {
        let c = crc16(&v.to_le_bytes()) as u32;
        v = (c | c << 16) ^ 0x20201124;
        word.copy_from_slice(&v.to_le_bytes());
    }
    result
}
pub fn code_payload(data: &[u8], session: &Session, decrypt: bool, base: u32) -> Result<Vec<u8>> {
    if !data.len().is_multiple_of(16) || base as u64 + data.len() as u64 > 1u64 << 32 {
        return Err(invalid("invalid AES payload alignment/span"));
    }
    let cipher = Aes128::new(&session.key);
    let mut result = Vec::with_capacity(data.len());
    for (i, block) in data.as_chunks::<16>().0.iter().enumerate() {
        let offset = base + (i * 16) as u32;
        let iv = block_iv(offset);
        let seed = session.seed_crc ^ (offset >> 2) as u16;
        if decrypt {
            let mut p = cipher.decrypt_block(block);
            for j in 0..16 {
                p[j] ^= iv[j];
            }
            result.extend(xor_stream(&p, seed));
        } else {
            let mut p: [u8; 16] = xor_stream(block, seed).try_into().unwrap();
            for j in 0..16 {
                p[j] ^= iv[j];
            }
            result.extend_from_slice(&cipher.encrypt_block(&p));
        }
    }
    Ok(result)
}
pub fn encode_code_payload(data: &[u8], session: &Session, base: u32) -> Result<Vec<u8>> {
    code_payload(data, session, false, base)
}
pub fn decode_code_payload(data: &[u8], session: &Session, base: u32) -> Result<Vec<u8>> {
    code_payload(data, session, true, base)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crc_vectors() {
        assert_eq!(crc16(b"123456789"), 0x31c3);
        assert_eq!(crc16_ccitt_false(b"123456789"), 0x29b1);
        assert_eq!(crc8_jieli(b"123456789"), 0xa1);
    }
    #[test]
    fn fips197() {
        let key = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let p = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        let c = [
            0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
            0xc5, 0x5a,
        ];
        let aes = Aes128::new(&key);
        assert_eq!(aes.encrypt_block(&p), c);
        assert_eq!(aes.decrypt_block(&c), p);
    }
    #[test]
    fn cdb_go_vector() {
        let mut plain = build_cdb(0xfc0a, 0, 16, 0);
        plain[14] = 1;
        let wire = [
            0xfc, 0xd4, 0xbc, 0x78, 0xd1, 0xa2, 0x44, 0x98, 0x31, 0x43, 0xa7, 0x6f, 0xff, 0xfe,
            0xfd, 0x21,
        ];
        assert_eq!(encode_cdb(&plain), wire);
        assert_eq!(&decode_cdb(&wire).unwrap()[..15], &plain[..15]);
        let mut corrupt = wire;
        corrupt[15] ^= 1;
        assert!(decode_cdb(&corrupt).is_err());
    }
    #[test]
    fn handshake_and_blocks() {
        let (reply, s) = handshake_response(b"12345678", b"ABCDEFGH");
        assert_eq!(decode_handshake_reply(&reply).unwrap(), *b"ABCDEFGH");
        assert_eq!(s, derive_session(b"12345678", b"ABCDEFGH"));
        for base in [0, 0x1000, 0xffff_ffc0] {
            let data: Vec<u8> = (0..64).collect();
            let c = encode_code_payload(&data, &s, base).unwrap();
            assert_eq!(decode_code_payload(&c, &s, base).unwrap(), data);
            assert_eq!(
                &c[16..32],
                encode_code_payload(&data[16..32], &s, base + 16).unwrap()
            );
        }
        assert!(code_payload(&[0; 15], &s, false, 0).is_err());
        assert!(code_payload(&[0; 32], &s, false, 0xffff_fff0).is_err());
        assert!(decode_handshake_reply(&reply[..255]).is_err());
    }
    #[test]
    fn all_command_fields() {
        for command in (0xfb00..=0xfb08)
            .chain(0xfc00..=0xfc15)
            .chain([0xfb42, 0xfc85, 0xfc86, 0xf501, 0xfd00, 0xfd07])
        {
            let plain = build_cdb(command, 0x12345678, 0x200, 0x1234);
            let decoded = decode_cdb(&encode_cdb(&plain)).unwrap();
            assert_eq!(
                cdb_fields(&decoded),
                CdbFields {
                    command,
                    address: 0x12345678,
                    size: 512,
                    crc: 0x1234,
                    sequence: 0
                }
            );
        }
    }
}
