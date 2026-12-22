package lab

import (
	"slices"
	"testing"
)

type parsedInterface struct {
	number, class, subclass, endpointCount byte
}

func parseInterfaces(t *testing.T, config []byte) []parsedInterface {
	t.Helper()
	var interfaces []parsedInterface
	for offset := 9; offset < len(config); {
		length := int(config[offset])
		if length < 2 || offset+length > len(config) {
			t.Fatalf("malformed descriptor at offset %d", offset)
		}
		if config[offset+1] == 4 {
			interfaces = append(interfaces, parsedInterface{
				number: config[offset+2], class: config[offset+5],
				subclass: config[offset+6], endpointCount: config[offset+4],
			})
		}
		offset += length
	}
	return interfaces
}

// topLevelReports returns the report ID of every top-level collection in
// declaration order, which is the order Windows uses for &col01, &col02, ...
func topLevelReports(t *testing.T, descriptor []byte) [][]byte {
	t.Helper()
	var reports [][]byte
	depth := 0
	for offset := 0; offset < len(descriptor); {
		prefix := descriptor[offset]
		if prefix == 0xfe {
			if offset+2 > len(descriptor) {
				t.Fatalf("truncated long item at %d", offset)
			}
			offset += 3 + int(descriptor[offset+1])
			continue
		}
		size := int(prefix & 3)
		if size == 3 {
			size = 4
		}
		if offset+1+size > len(descriptor) {
			t.Fatalf("truncated item at %d", offset)
		}
		data := descriptor[offset+1 : offset+1+size]
		// bType: 0 main, 1 global, 2 local; bTag: high nibble.
		tag, kind := prefix&0xf0, (prefix>>2)&3
		switch {
		case tag == 0xa0 && kind == 0: // Collection (Main)
			if depth == 0 {
				reports = append(reports, nil)
			}
			depth++
		case tag == 0xc0 && kind == 0: // End Collection (Main)
			depth--
			if depth < 0 {
				t.Fatalf("unbalanced collection at %d", offset)
			}
		case tag == 0x80 && kind == 1: // Report ID (Global)
			if depth == 1 && len(reports) > 0 {
				reports[len(reports)-1] = data
			}
		}
		offset += 1 + size
	}
	if depth != 0 {
		t.Fatalf("unbalanced collections: depth %d", depth)
	}
	return reports
}

func TestAppConfigurationIsComposite(t *testing.T) {
	_, config, _, err := Descriptors("app", "br28")
	if err != nil {
		t.Fatal(err)
	}
	if config[4] != appInterfaceCount {
		t.Fatalf("bNumInterfaces = %d, want %d", config[4], appInterfaceCount)
	}
	interfaces := parseInterfaces(t, config)
	numbers := make([]byte, len(interfaces))
	for i, iface := range interfaces {
		numbers[i] = iface.number
	}
	if !slices.Equal(numbers, []byte{0, 1, 2, 3}) {
		t.Fatalf("interface numbers = %v, want [0 1 2 3]", numbers)
	}
	if got := interfaces[ifaceHID]; got.class != 3 || got.endpointCount != 1 {
		t.Fatalf("HID interface = %+v, want class 3 with one interrupt IN endpoint", got)
	}
	// Windows loads usbccgp.sys and prefixes children with &MI_03 only when the
	// configuration holds several interfaces and interface 3 stays a HID function.
	if got := interfaceClassDescriptor(config, ifaceHID); got == nil || int(le.Uint16(got[7:])) != len(ReportDescriptor()) {
		t.Fatalf("HID descriptor of interface %d = %x", ifaceHID, got)
	}
	if got := interfaceClassDescriptor(config, ifaceAudioControl); got != nil {
		t.Fatalf("audio interface %d declares a HID descriptor: %x", ifaceAudioControl, got)
	}
	inventory := Interfaces("app")
	if len(inventory) != len(interfaces) {
		t.Fatalf("inventory has %d interfaces, configuration has %d", len(inventory), len(interfaces))
	}
	for i, iface := range interfaces {
		if inventory[i].BInterfaceClass != iface.class || inventory[i].BInterfaceSubClass != iface.subclass {
			t.Fatalf("inventory %d = %+v, configuration interface = %+v", i, inventory[i], iface)
		}
	}
}

func TestReportDescriptorCollectionOrder(t *testing.T) {
	reports := topLevelReports(t, ReportDescriptor())
	want := [][]byte{{0x01}, {hidReportHeadset}, {hidReportSettings}}
	if len(reports) != len(want) {
		t.Fatalf("top-level collections = %x, want %x", reports, want)
	}
	for i := range want {
		if !slices.Equal(reports[i], want[i]) {
			t.Fatalf("collection col%02d declares report %x, want %x", i+1, reports[i], want[i])
		}
	}
}

func TestUbootConfigurationStaysSingleInterface(t *testing.T) {
	_, config, _, err := Descriptors("uboot", "br28")
	if err != nil {
		t.Fatal(err)
	}
	if config[4] != 1 || len(parseInterfaces(t, config)) != 1 {
		t.Fatalf("uboot configuration holds %d interfaces, want 1", config[4])
	}
}
