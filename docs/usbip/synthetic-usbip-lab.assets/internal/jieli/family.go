// Package jieli holds shared protocol facts, independent of transport/model policy.
package jieli

import (
	"fmt"
	"slices"
	"strings"
)

type RecordFormat uint8

const (
	RecordHeaders RecordFormat = iota
	RecordPdcBlock
	RecordXorVidPid
)

// Family describes mechanics recovered from the installed DLL's worker.
// It is not a product/firmware allowlist or a loader-compatibility certificate.
type Family struct {
	Chip                   byte // internal flash-header CPU discriminator, not product identity
	Name                   string
	RAMBase                uint32
	RecordFormat           RecordFormat
	StageOffset, StageSize int
}

var families = [...]Family{
	{Name: "br21", RecordFormat: RecordPdcBlock, Chip: 5, RAMBase: 0x2000, StageOffset: 0x80, StageSize: 0x20},
	{Name: "br22", Chip: 1, RAMBase: 0x2000, StageOffset: 0xa0, StageSize: 0x40},
	{Name: "br23", Chip: 2, RAMBase: 0x12000}, {Name: "br25", Chip: 3, RAMBase: 0x12000},
	{Name: "br27", Chip: 18, RAMBase: 0x120000}, {Name: "br28", Chip: 9, RAMBase: 0x120000},
	{Name: "br29", Chip: 20, RAMBase: 0x102000}, {Name: "br30", Chip: 6, RAMBase: 0x2000},
	{Name: "br36", Chip: 12, RAMBase: 0x20000}, {Name: "br50", Chip: 22, RAMBase: 0x112000},
	{Name: "bd19", Chip: 11, RAMBase: 0x2000}, {Name: "bd29", Chip: 7, RAMBase: 0x2000},
	{Name: "bd47", Chip: 29, RAMBase: 0x3f31000}, {Name: "bd49", Chip: 23, RAMBase: 0x3f01400},
	{Name: "wl80", RecordFormat: RecordXorVidPid, Chip: 14, RAMBase: 0x1c02000}, {Name: "wl82", RecordFormat: RecordXorVidPid, Chip: 16, RAMBase: 0x1c02000},
	{Name: "wl83", RecordFormat: RecordXorVidPid, Chip: 27, RAMBase: 0x103000},
}

// AcceptsChip mirrors the DLL CPU-compatibility check before RAM upload.
func (f Family) AcceptsChip(chip byte) bool {
	if f.Name == "br22" {
		return chip < 2
	}
	return chip == f.Chip
}

func LookupFamily(name string) (Family, error) {
	for _, f := range families {
		if strings.EqualFold(f.Name, name) {
			return f, nil
		}
	}
	return Family{}, fmt.Errorf("RAM loader mechanics for chip %q are not implemented", name)
}

// Families returns an owned snapshot, never the shared backing array.
func Families() []Family { return slices.Clone(families[:]) }
