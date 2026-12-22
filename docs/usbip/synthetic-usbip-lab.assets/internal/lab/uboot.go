package lab

import (
	"bytes"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"math"
	"slices"
	"strconv"
	"strings"

	"hecate-virtual-usb/internal/jieli"
)

const (
	ramWrite      = 0xfb06
	ramRead       = 0xfd07
	ramExecute    = 0xfb08
	sessionStart  = 0xf501
	flashQuery    = 0xfc0a
	bufferQuery   = 0xfc14
	productConfig = 0xfc85
	productRecord = 0xfc86
	eraseSector   = 0xfb01
	erasePage     = 0xfb42
	norWrite      = 0xfb04
	verifyCRC     = 0xfc13
	loaderReset   = 0xfc0c
)

// JEDECID is the simulated NOR identification; JSON accepts decimal or 0x-prefixed hex.
type JEDECID uint32

// ParseJEDECID accepts the same textual forms as the --jedec-id flag.
func ParseJEDECID(text string) (JEDECID, error) {
	digits := strings.ToLower(strings.TrimSpace(text))
	base := 10
	if strings.HasPrefix(digits, "0x") {
		base, digits = 16, digits[2:]
	}
	id, err := strconv.ParseUint(digits, base, 32)
	if err != nil {
		return 0, fmt.Errorf("invalid JEDEC ID %q: %w", text, err)
	}
	return JEDECID(id), nil
}

// UnmarshalJSON accepts a JSON number or a decimal/hexadecimal string.
func (j *JEDECID) UnmarshalJSON(data []byte) error {
	var quoted string
	text := string(bytes.TrimSpace(data))
	if json.Unmarshal(data, &quoted) == nil {
		text = quoted
	}
	id, err := ParseJEDECID(text)
	if err != nil {
		return err
	}
	*j = id
	return nil
}

// ModelConfig is the declarative fixture schema shared by --device-config and the CLI flags.
type ModelConfig struct {
	Family        string  `json:"family"`
	FlashSize     int     `json:"flash_size"`
	VID           string  `json:"vid"`
	PID           string  `json:"pid"`
	Alignment     int     `json:"alignment"`
	JEDECID       JEDECID `json:"jedec_id"`
	TransferLimit uint32  `json:"transfer_limit"`
	OpaqueHash    string  `json:"opaque_hash"`
	OpaqueReply   []byte  `json:"opaque_reply"`
	JEDECReply    []byte  `json:"jedec_reply"`
	BufferReply   []byte  `json:"buffer_reply"`
}

func Preset(name string) (ModelConfig, error) {
	switch name {
	case "", "default":
		return ModelConfig{}, nil
	case "headset":
		return ModelConfig{Family: "br28", VID: "35BB", PID: "A21F", Alignment: 4096}, nil
	case "dongle":
		return ModelConfig{Family: "br28", VID: "35BB", PID: "A220", Alignment: 256}, nil
	default:
		return ModelConfig{}, fmt.Errorf("unknown preset %q", name)
	}
}

// prepare resolves declarative settings and takes ownership of raw overrides.
func (c *ModelConfig) prepare() (jieli.Family, error) {
	if c.Family == "" {
		c.Family = "br28"
	}
	f, err := jieli.LookupFamily(c.Family)
	if err != nil {
		return f, err
	}
	c.Family = f.Name
	if c.FlashSize == 0 {
		c.FlashSize = FlashSize
	}
	if c.FlashSize < 0 || c.FlashSize > FlashSize {
		return f, fmt.Errorf("FlashSize must be between 1 and %d", FlashSize)
	}
	if c.Alignment != 0 && c.Alignment != 256 && c.Alignment != 4096 {
		return f, fmt.Errorf("Alignment must be 0, 256 or 4096")
	}
	if c.OpaqueHash != "" {
		hash, err := hex.DecodeString(c.OpaqueHash)
		if err != nil || len(hash) != sha256.Size {
			return f, fmt.Errorf("OpaqueHash must be a hex SHA-256 digest")
		}
		c.OpaqueHash = strings.ToLower(c.OpaqueHash)
	}
	if c.JEDECID == 0 {
		c.JEDECID = 0xef4016
	}
	if c.TransferLimit == 0 {
		c.TransferLimit = 0x2000
	}
	if len(c.OpaqueReply) == 0 {
		vidMax, pidMax := 4, 16
		switch f.RecordFormat {
		case jieli.RecordPdcBlock:
			pidMax = 12
		case jieli.RecordXorVidPid:
			vidMax, pidMax = 28, 28
		}
		if len(c.VID) > vidMax || len(c.PID) > pidMax || strings.IndexFunc(c.VID+c.PID, func(r rune) bool { return r < 32 || r > 126 }) >= 0 {
			return f, fmt.Errorf("product identity must fit printable ASCII fields (VID %d bytes, PID %d bytes)", vidMax, pidMax)
		}
		c.OpaqueReply = BuildProductRecord(f, *c)
	} else {
		c.OpaqueReply = slices.Clone(c.OpaqueReply)
	}
	if len(c.JEDECReply) == 0 {
		c.JEDECReply = make([]byte, 16)
		copy(c.JEDECReply, []byte{0xfc, 0x0a, 3})
		le.PutUint32(c.JEDECReply[4:], uint32(c.JEDECID))
	} else {
		c.JEDECReply = slices.Clone(c.JEDECReply)
	}
	if len(c.BufferReply) == 0 {
		c.BufferReply = make([]byte, 16)
		binary.BigEndian.PutUint16(c.BufferReply, bufferQuery)
		binary.BigEndian.PutUint32(c.BufferReply[2:], c.TransferLimit)
	} else {
		c.BufferReply = slices.Clone(c.BufferReply)
	}
	if len(c.OpaqueReply) != 512 || len(c.JEDECReply) != 16 || len(c.BufferReply) != 16 {
		return f, fmt.Errorf("expected 512-byte OpaqueReply and 16-byte JEDECReply and BufferReply")
	}
	return f, nil
}

// BuildProductRecord synthesizes the family-specific FC86 identity and its outer checksum.
func BuildProductRecord(f jieli.Family, c ModelConfig) []byte {
	record := make([]byte, 512)
	size := 0xc4
	if f.RecordFormat == jieli.RecordPdcBlock {
		size = 0x104
	}
	if c.VID == "" && c.PID == "" && c.Alignment == 0 {
		// Erased identity area; neither these bytes nor zero padding decode as a valid header.
		copy(record[4:100], slices.Repeat([]byte{0xff}, 96))
	} else {
		switch f.RecordFormat {
		case jieli.RecordHeaders:
			raw := record[4:36]
			copy(raw[4:8], c.VID)
			copy(raw[16:], c.PID)
			h := jieli.XORStream(raw, 0xffff)
			alignment := c.Alignment
			if alignment == 0 {
				alignment = 4096
			}
			h[13] = byte(alignment >> 8)
			le.PutUint16(h, jieli.CRC16(h[2:]))
			copy(raw, jieli.XORStream(h, 0xffff))
		case jieli.RecordPdcBlock:
			copy(record[0xc4:], "pdc:")
			copy(record[0xc4+20:0xc4+32], c.PID)
		case jieli.RecordXorVidPid:
			for i, field := range []string{"vid:" + c.VID, "pid:" + c.PID} {
				var buf [32]byte
				copy(buf[:], field)
				copy(record[0x44+i*32:], jieli.XORStream(buf[:], 0xffff))
			}
		}
	}
	le.PutUint16(record, jieli.CRC16(record[2:size]))
	return record
}

func span(offset, size uint32, limit int) bool { return uint64(offset)+uint64(size) <= uint64(limit) }

func (m *Model) isPlainRAMCDB(raw []byte) bool {
	be := binary.BigEndian
	cmd := be.Uint16(raw)
	if cmd != ramWrite && cmd != ramRead && cmd != ramExecute {
		return false
	}
	return be.Uint32(raw[11:15]) == 0 && be.Uint32(raw[2:6]) >= m.family.RAMBase
}

func (m *Model) vendor(raw, data []byte, length int, incoming bool) ([]byte, error) {
	if len(raw) != 16 {
		return nil, fmt.Errorf("vendor CDB must be 16 bytes")
	}
	be := binary.BigEndian
	cmd := be.Uint16(raw)
	plain := raw
	ramStage := m.Crypto == nil && (cmd == ramWrite || cmd == ramRead || cmd == ramExecute)
	if !ramStage && m.isPlainRAMCDB(raw) {
		if decoded, err := jieli.DecodeCDB(raw); err != nil || be.Uint32(decoded[11:15]) != m.sequence+1 {
			m.Crypto = nil
			ramStage = true
		}
	}
	if !ramStage {
		var err error
		plain, err = jieli.DecodeCDB(raw)
		if err != nil {
			return nil, err
		}
		seq := be.Uint32(plain[11:15])
		cmd = be.Uint16(plain)
		if cmd == sessionStart {
			if seq == 0 {
				return nil, fmt.Errorf("unexpected CDB sequence 0 on session start")
			}
			m.sequence = seq
		} else {
			if m.sequence == math.MaxUint32 || seq != m.sequence+1 {
				return nil, fmt.Errorf("unexpected CDB sequence %d after %d", seq, m.sequence)
			}
			m.sequence = seq
		}
	}
	m.event("vendor_cdb", map[string]any{"raw": fmt.Sprintf("%x", raw), "plain": fmt.Sprintf("%x", plain), "length": length, "incoming": incoming, "sequence": be.Uint32(plain[11:15])})
	if cmd == sessionStart {
		reply, s, err := jieli.Handshake(plain[2:10], make([]byte, 8))
		if err == nil {
			m.Crypto = s
		}
		return reply, err
	}
	addr := be.Uint32(plain[2:])
	size := uint32(be.Uint16(plain[6:]))
	if len(data) > 0 && m.Crypto != nil {
		var base uint32
		if cmd == norWrite {
			base = addr
		}
		var err error
		data, err = jieli.CodePayload(data, m.Crypto, true, base)
		if err != nil {
			return nil, err
		}
	}
	reply := make([]byte, 16)
	be.PutUint16(reply, cmd)
	switch cmd {
	case ramWrite, ramRead:
		base := m.family.RAMBase
		if addr < base || !span(addr-base, size, len(m.RAM)) {
			return nil, fmt.Errorf("RAM bounds")
		}
		region := m.RAM[addr-base : addr-base+size]
		if cmd == ramRead {
			reply = slices.Clone(region)
		} else {
			if len(data) != len(region) || jieli.CRC16(data) != le.Uint16(plain[9:]) {
				return nil, fmt.Errorf("RAM write size or CRC")
			}
			copy(region, data)
			return nil, nil
		}
	case ramExecute:
		if addr != m.family.RAMBase {
			return nil, fmt.Errorf("execute address")
		}
		m.Loader = true
	case flashQuery:
		reply = slices.Clone(m.Config.JEDECReply)
	case bufferQuery:
		reply = slices.Clone(m.Config.BufferReply)
	case productConfig:
		m.Opaque = nil // FC86 must not answer a rejected check with an older record.
		if !m.Loader || len(data) != 256 {
			return nil, fmt.Errorf("product config requires loader and 256 bytes")
		}
		digest := jieli.Hash(data)
		m.event("product_config", map[string]any{"sha256": digest})
		if m.Config.OpaqueHash != "" && digest != m.Config.OpaqueHash {
			return nil, fmt.Errorf("product config hash mismatch")
		}
		m.Opaque = slices.Clone(data)
		return nil, nil
	case productRecord:
		if len(m.Opaque) == 0 || length != 512 {
			return nil, fmt.Errorf("product record prerequisites")
		}
		reply = slices.Clone(m.Config.OpaqueReply)
	case verifyCRC:
		if !span(addr, size, len(m.Flash)) {
			return nil, fmt.Errorf("CRC bounds")
		}
		be.PutUint16(reply[2:], jieli.CRC16(m.Flash[addr:addr+size]))
	case eraseSector, erasePage:
		n := uint32(4096)
		if cmd == erasePage {
			n = 256
		}
		if addr%n != 0 || !span(addr, n, len(m.Flash)) {
			return nil, fmt.Errorf("erase bounds")
		}
		region := m.Flash[addr : addr+n]
		for i := range region {
			region[i] = 0xff
		}
	case norWrite:
		if !span(addr, size, len(m.Flash)) || len(data) != int(size) || jieli.CRC16(data) != be.Uint16(plain[9:]) {
			return nil, fmt.Errorf("NOR write bounds, size or CRC")
		}
		region := m.Flash[addr : addr+size]
		for i, v := range data {
			if region[i]&v != v {
				return nil, fmt.Errorf("NOR write attempts zero-to-one")
			}
		}
		copy(region, data)
		return nil, nil
	case loaderReset:
		// Encode the final acknowledgement with the old session key.
	default:
		return nil, fmt.Errorf("unsupported vendor command %04x", cmd)
	}
	if m.Crypto != nil {
		var err error
		reply, err = jieli.CodePayload(reply, m.Crypto, false, 0)
		if err != nil {
			return nil, err
		}
	}
	if cmd == loaderReset {
		m.Loader, m.Crypto, m.sequence, m.Opaque = false, nil, 0, nil
	}
	return reply, nil
}
