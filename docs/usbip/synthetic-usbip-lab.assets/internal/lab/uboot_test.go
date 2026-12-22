package lab

import (
	"encoding/binary"
	"testing"

	"hecate-virtual-usb/internal/jieli"
)

func encodeTestCDB(plain []byte) []byte {
	t := jieli.CRC8(plain[:15])
	seed := uint16(t)<<8 | uint16(t^0xff)
	wire := make([]byte, 16)
	wire[0] = plain[0]
	copy(wire[1:15], jieli.XORStream(plain[1:15], seed))
	wire[15] = t
	return wire
}

func makeCodedCDB(cmd uint16, seq uint32) []byte {
	plain := make([]byte, 16)
	binary.BigEndian.PutUint16(plain[0:2], cmd)
	binary.BigEndian.PutUint32(plain[11:15], seq)
	return encodeTestCDB(plain)
}

func TestUBOOTSessionSequenceAndReentry(t *testing.T) {
	cfg, err := Preset("headset")
	if err != nil {
		t.Fatalf("Preset: %v", err)
	}
	m, err := NewConfiguredModel("uboot", cfg, nil)
	if err != nil {
		t.Fatalf("NewModel: %v", err)
	}

	// Sequence 0 on session start must still be rejected.
	if _, err := m.vendor(makeCodedCDB(sessionStart, 0), nil, 256, true); err == nil {
		t.Fatalf("expected sessionStart with seq=0 to fail")
	}

	// Official jl_firmware_upgrade_x64.dll starts coded session at seq=92 (after 91 RAM-stage CDBs).
	if _, err := m.vendor(makeCodedCDB(sessionStart, 92), nil, 256, true); err != nil {
		t.Fatalf("sessionStart(seq=92) failed: %v", err)
	}
	if _, err := m.vendor(makeCodedCDB(flashQuery, 93), nil, 16, true); err != nil {
		t.Fatalf("flashQuery(seq=93) failed: %v", err)
	}
	// Out-of-order sequence after session start must fail.
	if _, err := m.vendor(makeCodedCDB(bufferQuery, 95), nil, 16, true); err == nil {
		t.Fatalf("expected out-of-order seq=95 after 93 to fail")
	}

	// Second plain RAM-stage upload (as issued by JL_upgradeDevice after JL_queryDevicePidVid)
	// must reset crypto state and allow a new sessionStart.
	ramReadCDB := make([]byte, 16)
	binary.BigEndian.PutUint16(ramReadCDB[0:2], ramRead)
	binary.BigEndian.PutUint32(ramReadCDB[2:6], m.family.RAMBase)
	binary.BigEndian.PutUint16(ramReadCDB[6:8], 512)
	ramReadCDB[15] = 0x5a
	if _, err := m.vendor(ramReadCDB, nil, 512, true); err != nil {
		t.Fatalf("second-phase plain ramRead failed: %v", err)
	}
	if m.Crypto != nil {
		t.Fatalf("expected Crypto to reset on second-phase RAM CDB")
	}
	if _, err := m.vendor(makeCodedCDB(sessionStart, 186), nil, 256, true); err != nil {
		t.Fatalf("second sessionStart(seq=186) failed: %v", err)
	}
}
