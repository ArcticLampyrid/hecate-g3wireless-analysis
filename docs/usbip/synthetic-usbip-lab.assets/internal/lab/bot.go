package lab

import (
	"encoding/binary"
	"fmt"
	"slices"
	"strings"
)

const (
	cbwSize                  = 31
	cswSize                  = 13
	scsiInquiry              = 0x12
	scsiRequestSense         = 0x03
	scsiReadCapacity10       = 0x25
	scsiReadFormatCapacities = 0x23
	scsiModeSense6           = 0x1a
	scsiRead10               = 0x28
	scsiWrite10              = 0x2a
)

type cbw struct {
	tag    uint32
	length uint32
	flags  byte
	cdb    []byte
}

func (m *Model) bulkOut(data []byte) error {
	if m.CBW == nil {
		if len(data) != cbwSize || string(data[:4]) != "USBC" {
			return fmt.Errorf("malformed CBW")
		}
		c := &cbw{tag: binary.LittleEndian.Uint32(data[4:]), length: binary.LittleEndian.Uint32(data[8:]), flags: data[12], cdb: data[15:]}
		if c.length > MaxTransfer || data[13] != 0 || data[14] < 1 || data[14] > 16 || data[12]&0x7f != 0 {
			return fmt.Errorf("CBW bounds")
		}
		c.cdb = slices.Clone(c.cdb[:data[14]])
		m.CBW = c
		m.OutData = nil
		if m.CBW.flags&0x80 != 0 || m.CBW.length == 0 {
			return m.finishSCSI()
		}
		return nil
	}
	if m.CBW.flags&0x80 != 0 || uint32(len(m.OutData)+len(data)) > m.CBW.length {
		return fmt.Errorf("unexpected OUT data")
	}
	m.OutData = append(m.OutData, data...)
	if uint32(len(m.OutData)) == m.CBW.length {
		return m.finishSCSI()
	}
	return nil
}
func (m *Model) finishSCSI() error {
	c := m.CBW
	status := byte(0)
	incoming := c.flags&0x80 != 0
	data, err := m.scsi(c.cdb, m.OutData, int(c.length), incoming)
	if err != nil {
		status = 1
		m.Sense = []byte{0x70, 0, 5, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0}
		m.event("scsi_rejected", map[string]any{"cdb": fmt.Sprintf("%x", c.cdb), "reason": err.Error()})
	}
	residue := uint32(0)
	if incoming && c.length > 0 {
		data = data[:min(len(data), int(c.length))]
		residue = c.length - uint32(len(data))
		m.push(data)
	}
	var csw [cswSize]byte
	copy(csw[:], "USBS")
	binary.LittleEndian.PutUint32(csw[4:], c.tag)
	binary.LittleEndian.PutUint32(csw[8:], residue)
	csw[12] = status
	m.push(csw[:])
	m.CBW = nil
	m.OutData = nil
	return nil
}
func (m *Model) scsi(cdb, data []byte, length int, incoming bool) ([]byte, error) {
	if len(cdb) < 2 {
		return nil, fmt.Errorf("short CDB")
	}
	switch cdb[0] {
	case 0xfb, 0xfc, 0xfd, 0xf5:
		return m.vendor(cdb, data, length, incoming)
	}
	m.noteSCSI(cdb[0])
	switch cdb[0] {
	case scsiInquiry:
		if len(cdb) < 3 {
			return nil, fmt.Errorf("short INQUIRY CDB")
		}
		return m.inquiry(cdb, length)
	case scsiRequestSense:
		return take(m.Sense, length), nil
	case 0, 0x1b, 0x1e, 0x35:
		return nil, nil
	case scsiReadCapacity10:
		var out [8]byte
		binary.BigEndian.PutUint32(out[:], diskSectors-1)
		binary.BigEndian.PutUint32(out[4:], sectorSize)
		return take(out[:], length), nil
	case scsiReadFormatCapacities:
		out := make([]byte, 12)
		out[3] = 8
		binary.BigEndian.PutUint32(out[4:], diskSectors)
		binary.BigEndian.PutUint32(out[8:], sectorSize)
		out[8] = 2
		return take(out, length), nil
	case scsiModeSense6:
		return take([]byte{3, 0, 0, 0}, length), nil
	case scsiRead10, scsiWrite10:
		if len(cdb) < 10 {
			return nil, fmt.Errorf("short read/write CDB")
		}
		lba := binary.BigEndian.Uint32(cdb[2:])
		count := binary.BigEndian.Uint16(cdb[7:])
		off := uint64(lba) * sectorSize
		size := uint64(count) * sectorSize
		if off+size > uint64(len(m.Disk)) {
			return nil, fmt.Errorf("disk bounds")
		}
		if cdb[0] == scsiRead10 {
			return take(m.Disk[off:off+size], length), nil
		}
		if uint64(len(data)) != size {
			return nil, fmt.Errorf("disk write length")
		}
		copy(m.Disk[off:], data)
		return nil, nil
	}
	return nil, fmt.Errorf("unsupported standard SCSI %x", cdb[0])
}

// noteSCSI records the first use of each standard CDB. A FAT mount repeats READ(10)
// thousands of times, so the transcript keeps a readable bring-up summary instead
// of one event per transfer.
func (m *Model) noteSCSI(opcode byte) {
	if m.scsiSeen[opcode] {
		return
	}
	m.scsiSeen[opcode] = true
	m.event("scsi_standard", map[string]any{"opcode": fmt.Sprintf("%02x", opcode)})
}

func (m *Model) inquiry(cdb []byte, length int) ([]byte, error) {
	if cdb[1]&1 != 0 {
		if cdb[2] == 0 {
			return take([]byte{0, 0, 0, 2, 0, 0x80}, length), nil
		}
		if cdb[2] == 0x80 {
			out := append([]byte{0, 0x80, 0, byte(len(Serial))}, []byte(Serial)...)
			return take(out, length), nil
		}
		return nil, fmt.Errorf("VPD page")
	}
	out := append([]byte{0, 0x80, 0, 1, 31, 0, 0, 0}, []byte(fmt.Sprintf("%-8s%-16s1.00", strings.ToUpper(m.Config.Family), "UBOOT1.00"))...)
	return take(out, length), nil
}
