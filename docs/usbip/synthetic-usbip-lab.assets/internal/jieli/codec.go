// Shared wire codec; independent of device transport and the synthetic model.
package jieli

import (
	"crypto/aes"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"fmt"
	"slices"
)

var le = binary.LittleEndian
var be = binary.BigEndian

func Hash(data []byte) string { h := sha256.Sum256(data); return hex.EncodeToString(h[:]) }
func CRC16(data []byte) uint16 {
	var c uint16
	for _, v := range data {
		c ^= uint16(v) << 8
		for range 8 {
			if c&0x8000 != 0 {
				c = c<<1 ^ 0x1021
			} else {
				c <<= 1
			}
		}
	}
	return c
}
func CRC8(data []byte) byte {
	var c byte
	for _, v := range data {
		c ^= v
		for range 8 {
			if c&1 != 0 {
				c = c>>1 ^ 0x8c
			} else {
				c >>= 1
			}
		}
	}
	return c
}
func XORStream(data []byte, key uint16) []byte {
	r := make([]byte, len(data))
	for i, v := range data {
		r[i] = v ^ byte(key)
		if key&0x8000 != 0 {
			key = key<<1 ^ 0x1021
		} else {
			key <<= 1
		}
	}
	return r
}
func tailSeed(t byte) uint16 { return uint16(t)<<8 | uint16(t^255) }
func EncodeCDB(plain []byte) ([]byte, error) {
	if len(plain) != 16 {
		return nil, fmt.Errorf("vendor CDB must be 16 bytes")
	}
	t := CRC8(plain[:15])
	r := make([]byte, 16)
	r[0] = plain[0]
	copy(r[1:15], XORStream(plain[1:15], tailSeed(t)))
	r[15] = t
	return r, nil
}
func DecodeCDB(raw []byte) ([]byte, error) {
	if len(raw) != 16 {
		return nil, fmt.Errorf("vendor CDB must be 16 bytes")
	}
	r := slices.Clone(raw)
	copy(r[1:15], XORStream(raw[1:15], tailSeed(raw[15])))
	if CRC8(r[:15]) != raw[15] {
		return nil, fmt.Errorf("vendor CDB CRC8 mismatch")
	}
	return r, nil
}

type Session struct {
	Key     [16]byte
	SeedCRC uint16
}

// DecodeHandshakeReply reverses the 256-byte F5/01 reply and returns the device nonce.
func DecodeHandshakeReply(reply []byte) ([]byte, error) {
	if len(reply) != 256 {
		return nil, fmt.Errorf("handshake reply size: %d", len(reply))
	}
	t := reply[255]
	plain := XORStream(reply[:255], tailSeed(t))
	if plain[0] != 0xf5 || plain[1] != 1 {
		return nil, fmt.Errorf("handshake reply header %x tail %02x", plain[:16], t)
	}
	return slices.Clone(plain[128:136]), nil
}

func Handshake(host, device []byte) ([]byte, *Session, error) {
	if len(host) != 8 || len(device) != 8 {
		return nil, nil, fmt.Errorf("nonce size")
	}
	plain := make([]byte, 256)
	copy(plain, []byte{0xf5, 1})
	copy(plain[128:], device)
	t := CRC8(plain[:255])
	reply := append(XORStream(plain[:255], tailSeed(t)), t)
	seed := slices.Concat(host, device)
	block, _ := aes.NewCipher([]byte("jielikeji2010ipo"))
	key := make([]byte, 16)
	block.Encrypt(key, seed)
	s := &Session{SeedCRC: CRC16(seed)}
	copy(s.Key[:], XORStream(key, 0x192c))
	return reply, s, nil
}
func blockIV(offset uint32) []byte {
	result := make([]byte, 16)
	value := offset
	for i := range 4 {
		var buf [4]byte
		le.PutUint32(buf[:], value)
		c := uint32(CRC16(buf[:]))
		value = (c | c<<16) ^ 0x20201124
		le.PutUint32(result[4*i:], value)
	}
	return result
}

// Each block uses a newly derived IV, not one continuous CBC stream.
func CodePayload(data []byte, s *Session, decrypt bool, base uint32) ([]byte, error) {
	if s == nil || len(data)%16 != 0 || uint64(base)+uint64(len(data)) > 1<<32 {
		return nil, fmt.Errorf("invalid AES state/alignment/span")
	}
	cipher, _ := aes.NewCipher(s.Key[:])
	r := make([]byte, len(data))
	tmp := make([]byte, 16)
	for i := 0; i < len(data); i += 16 {
		offset := base + uint32(i)
		iv := blockIV(offset)
		seed := s.SeedCRC ^ uint16(offset>>2)
		if decrypt {
			cipher.Decrypt(tmp, data[i:i+16])
			for j := range 16 {
				tmp[j] ^= iv[j]
			}
			copy(r[i:], XORStream(tmp, seed))
		} else {
			copy(tmp, XORStream(data[i:i+16], seed))
			for j := range 16 {
				tmp[j] ^= iv[j]
			}
			cipher.Encrypt(r[i:i+16], tmp)
		}
	}
	return r, nil
}
