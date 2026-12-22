package lab

import (
	"encoding/binary"
	"fmt"
	"slices"
	"strings"
	"unicode/utf16"

	usbip "github.com/sagernet/sing-usbip"
)

const Serial = "FAKE_ONLY_NOT_HARDWARE"

var le = binary.LittleEndian

const sectorSize = 512
const diskSectors = 2048
const fatSectors = 6
const FlashSize = 0x400000 // synthetic capacity; not a physical G3 claim
const MaxTransfer = 1 << 20

// Interface numbers of the app personality. Windows loads usbccgp.sys only for a
// configuration with several interfaces, and the vendor application opens the
// vendor collection through the hardware path "mi_03&col02", so the HID function
// stays on interface 3.
const (
	ifaceAudioControl = 0
	ifaceAudioStream  = 1
	ifaceHID          = 3
	appInterfaceCount = 4
)

func validMode(mode string) bool { return mode == "app" || mode == "uboot" }

// ReportDescriptor declares the HID collections of interface 3. Windows numbers
// application collections in declaration order, so the consumer collection is
// COL01, the headset channel (0xE0) is COL02, and the settings namespace (0xED) is
// COL03. The vendor application matches "mi_03&col02" by path, so this order is
// part of the compatibility surface. Every report must be byte-aligned: Windows
// rejects a HID function with "report is not byte aligned" (Code 10) otherwise,
// hence one 8-bit consumer field instead of a single bit.
func ReportDescriptor() []byte {
	descriptor := []byte{
		0x05, 0x0c, // Usage Page (Consumer)
		0x09, 0x01, // Usage (Consumer Control)
		0xa1, 0x01, // Collection (Application)
		0x85, 0x01, //   Report ID (1)
		0x15, 0x00, //   Logical Minimum (0)
		0x25, 0x01, //   Logical Maximum (1)
		0x75, 0x08, //   Report Size (8)
		0x95, 0x01, //   Report Count (1)
		0x09, 0xe9, //   Usage (Volume Increment)
		0x81, 0x02, //   Input (Data, Variable, Absolute)
		0xc0, // End Collection
	}
	for _, id := range []byte{hidReportHeadset, hidReportSettings} {
		descriptor = append(descriptor, []byte{
			6, 2, 255, // Usage Page (vendor 0xFF02)
			9, 2, // Usage (2)
			0xa1, 1, // Collection (Application)
			0x85, id, //   Report ID
			0x15, 0, //   Logical Minimum (0)
			0x26, 255, 0, //   Logical Maximum (255)
			0x75, 8, //   Report Size (8)
			0x95, 63, //   Report Count (63)
			9, 2, 0x81, 2, //   Input (Data, Variable, Absolute)
			9, 2, 0x91, 2, //   Output (Data, Variable, Absolute)
			0xc0, // End Collection
		}...)
	}
	return descriptor
}

// Interfaces returns the USB/IP inventory record of every configuration interface.
// It mirrors the descriptor layout so clients and the exporter cannot disagree.
func Interfaces(mode string) []usbip.DeviceInterface {
	if mode == "uboot" {
		return []usbip.DeviceInterface{{BInterfaceClass: 8, BInterfaceSubClass: 6, BInterfaceProtocol: 0x50}}
	}
	return []usbip.DeviceInterface{
		{BInterfaceClass: 1, BInterfaceSubClass: 1},
		{BInterfaceClass: 1, BInterfaceSubClass: 2},
		{BInterfaceClass: 1, BInterfaceSubClass: 2},
		{BInterfaceClass: 3},
	}
}

func StringDescriptor(text string) []byte {
	chars := utf16.Encode([]rune(text))
	result := make([]byte, 2+len(chars)*2)
	result[0] = byte(len(result))
	result[1] = 3
	for i, v := range chars {
		le.PutUint16(result[2+2*i:], v)
	}
	return result
}

func interfaceDescriptor(number, alternate, endpoints, class, subclass, protocol byte) []byte {
	return []byte{9, 4, number, alternate, endpoints, class, subclass, protocol, 0}
}

func endpointDescriptor(address, attributes, maxPacket, interval byte) []byte {
	return []byte{7, 5, address, attributes, maxPacket, 0, interval}
}

// hidClassDescriptor declares the single report descriptor of a HID interface.
func hidClassDescriptor(reportLength int) []byte {
	descriptor := []byte{9, 0x21, 0x11, 0x01, 0, 1, 0x22, 0, 0}
	le.PutUint16(descriptor[7:], uint16(reportLength))
	return descriptor
}

// interfaceClassDescriptor returns the HID class descriptor that belongs to one
// configuration interface, or nil when the interface is not a HID function.
func interfaceClassDescriptor(config []byte, iface int) []byte {
	current := -1
	for offset := 9; offset+2 <= len(config); {
		length := int(config[offset])
		if length < 2 || offset+length > len(config) {
			return nil
		}
		switch config[offset+1] {
		case 4:
			current = int(config[offset+2])
		case 0x21:
			if current == iface {
				return config[offset : offset+length]
			}
		}
		offset += length
	}
	return nil
}

// audioControlDescriptors form the USB Audio 1.0 control interface of MI_00: one
// streaming input terminal feeding one speaker output terminal, bound to the
// streaming interface MI_01.
func audioControlDescriptors() []byte {
	header := []byte{9, 0x24, 0x01, 0x00, 0x01, 0, 0, 1, ifaceAudioStream}
	terminal := []byte{12, 0x24, 0x02, 1, 0x01, 0x01, 0, 2, 0x03, 0x00, 0, 0}
	speaker := []byte{9, 0x24, 0x03, 2, 0x01, 0x03, 0, 1, 0}
	le.PutUint16(header[5:], uint16(len(header)+len(terminal)+len(speaker)))
	return slices.Concat(header, terminal, speaker)
}

// appFunctions builds the four-interface composite configuration of 35BB:A21F.
// MI_00..MI_02 present the audio function and carry no endpoint, so the model never
// serves isochronous traffic; MI_03 carries the vendor HID collections.
func appFunctions() []byte {
	functions := interfaceDescriptor(ifaceAudioControl, 0, 0, 1, 1, 0)
	functions = append(functions, audioControlDescriptors()...)
	for _, number := range []byte{ifaceAudioStream, ifaceAudioStream + 1} {
		functions = append(functions, interfaceDescriptor(number, 0, 0, 1, 2, 0)...)
	}
	functions = append(functions, interfaceDescriptor(ifaceHID, 0, 1, 3, 0, 0)...)
	functions = append(functions, hidClassDescriptor(len(ReportDescriptor()))...)
	functions = append(functions, endpointDescriptor(0x82, 3, 64, 4)...)
	return functions
}

func Descriptors(mode, family string) ([]byte, []byte, map[byte][]byte, error) {
	if !validMode(mode) {
		return nil, nil, nil, fmt.Errorf("unsupported personality")
	}
	dev := []byte{18, 1, 0, 2, 0, 0, 0, 64, 0, 0, 0, 0, 0, 1, 1, 2, 3, 1}
	var ifaces []byte
	count := 1
	product := "HECATE G3 FAKE ONLY"
	if mode == "uboot" {
		le.PutUint16(dev[8:], 0x4c4a)
		le.PutUint16(dev[10:], 0x3442)
		product = strings.ToUpper(family) + " UBOOT FAKE ONLY"
		ifaces = []byte{9, 4, 0, 0, 2, 8, 6, 0x50, 0, 7, 5, 2, 2, 0, 2, 0, 7, 5, 0x82, 2, 0, 2, 0}
	} else {
		le.PutUint16(dev[8:], 0x35bb)
		le.PutUint16(dev[10:], 0xa21f)
		ifaces, count = appFunctions(), appInterfaceCount
	}
	config := append([]byte{9, 2, 0, 0, byte(count), 1, 0, 0x80, 50}, ifaces...)
	le.PutUint16(config[2:], uint16(len(config)))
	strings := map[byte][]byte{0: {4, 3, 9, 4}, 1: StringDescriptor("HECATE SYNTHETIC LAB"), 2: StringDescriptor(product), 3: StringDescriptor(Serial)}
	return dev, config, strings, nil
}

func fatDisk() []byte {
	disk := make([]byte, diskSectors*sectorSize)
	copy(disk, []byte("\xeb\x3c\x90FAKEG3  "))
	le.PutUint16(disk[11:], sectorSize)
	disk[13] = 1
	le.PutUint16(disk[14:], 1)
	disk[16] = 2
	le.PutUint16(disk[17:], 64)
	le.PutUint16(disk[19:], diskSectors)
	disk[21] = 0xf8
	le.PutUint16(disk[22:], fatSectors)
	le.PutUint16(disk[24:], 1)
	le.PutUint16(disk[26:], 1)
	copy(disk[36:], []byte{0x80, 0, 0x29})
	le.PutUint32(disk[39:], 0x46414b45)
	copy(disk[43:], "FAKE ONLY  ")
	copy(disk[54:], "FAT12   ")
	copy(disk[510:], []byte{0x55, 0xaa})
	for _, sector := range []int{1, 1 + fatSectors} {
		copy(disk[sector*sectorSize:], []byte{0xf8, 255, 255})
	}
	return disk
}
func take(data []byte, n int) []byte {
	return slices.Clone(data[:min(len(data), max(n, 0))])
}

func (m *Model) control(setup, data []byte, length int) ([]byte, error) {
	if len(setup) != 8 {
		return nil, fmt.Errorf("setup length")
	}
	typ, request := setup[0], setup[1]
	value := binary.LittleEndian.Uint16(setup[2:])
	index := int(binary.LittleEndian.Uint16(setup[4:]))
	if request == 6 && (typ == 0x80 || typ == 0x81) {
		dev, cfg, strings, err := Descriptors(m.Mode, m.Config.Family)
		if err != nil {
			return nil, err
		}
		kind := byte(value >> 8)
		var out []byte
		switch kind {
		case 1:
			out = dev
		case 2:
			out = cfg
		case 3:
			out = strings[byte(value)]
		case 0x22:
			if m.Mode == "app" {
				out = ReportDescriptor()
			}
		case 0x21:
			out = interfaceClassDescriptor(cfg, index)
			if out == nil {
				return nil, fmt.Errorf("interface %d has no HID descriptor", index)
			}
		default:
			return nil, fmt.Errorf("unsupported descriptor")
		}
		return take(out, length), nil
	}
	classRequest := typ == 0x21 && request == 9 || typ == 0xa1 && request == 1
	if m.Mode == "app" && index == ifaceHID && classRequest {
		return m.hidControl(request, data, length)
	}
	// The lab declares audio interfaces without endpoints. Answer their class
	// requests with zeroes so usbaudio starts instead of failing on a stall.
	if m.Mode == "app" && index != ifaceHID && typ&0x60 == 0x20 {
		if typ&0x80 != 0 {
			return make([]byte, length), nil
		}
		return nil, nil
	}
	if m.Mode == "uboot" {
		if typ == 0xa1 && request == 0xfe {
			return []byte{0}, nil
		}
		if typ == 0x21 && request == 0xff {
			m.Output = nil
			m.CBW = nil
			m.OutData = nil
			return nil, nil
		}
	}
	if request == 0 && typ >= 0x80 && typ <= 0x82 {
		return make([]byte, 2), nil
	}
	if request == 8 && typ == 0x80 {
		return []byte{1}, nil
	}
	if request == 10 && typ == 0x81 {
		return []byte{0}, nil
	}
	switch {
	case request == 5 || request == 9 || request == 11 || request == 1 || request == 10 || request == 3 || request == 0:
		return nil, nil
	}
	return nil, fmt.Errorf("unsupported control %x", setup)
}
