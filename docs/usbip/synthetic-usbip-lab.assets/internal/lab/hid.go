package lab

import "fmt"

const (
	hidReportHeadset  = 0xe0
	hidReportSettings = 0xed

	hidInfo          = 0
	hidBattery       = 1
	hidMAC           = 2
	hidUpgrade       = 3
	hidAutoOff       = 4
	hidSound         = 6
	hidPromptVolume  = 7
	hidReset         = 8
	hidBind          = 0x0a
	hidConnection    = 0x0b
	hidAlternateMode = 0x0e
	hidStartup       = 0xef
)

func (m *Model) hidWrite(data []byte) error {
	if len(data) < 5 || data[0] != hidReportHeadset && data[0] != hidReportSettings || data[1] != 0x35 || data[2] != 0xbb {
		return fmt.Errorf("unknown HID frame")
	}
	if data[3] == 0 || int(data[3]) > len(data)-4 {
		return fmt.Errorf("invalid HID report length %d", data[3])
	}
	report, cmd := data[0], data[4]
	var payload []byte
	switch cmd {
	case hidInfo:
		payload = []byte{1, 100, 1, 1, 1, 3, 1, 0, 8}
	case hidBattery:
		payload = []byte{100, 1}
	case hidMAC:
		payload = []byte{0x11, 0x22, 0x33, 0x44, 0x55, 0x66}
	case hidUpgrade:
		m.Transition = true
	case hidAutoOff, hidSound, hidPromptVolume, hidReset, hidBind, hidConnection, hidAlternateMode:
		if data[3] >= 2 {
			m.Settings[cmd] = data[5]
			payload = []byte{0}
		}
	case hidStartup:
	default:
		return fmt.Errorf("unsupported HID command %x", cmd)
	}
	m.event("hid_command", map[string]any{"command": cmd, "raw": fmt.Sprintf("%x", data)})
	reply := make([]byte, 64)
	copy(reply, []byte{report, 0x35, 0xbb, byte(len(payload) + 1), cmd})
	copy(reply[5:], payload)
	m.push(reply)
	return nil
}

// hidControl handles the HID class requests on endpoint zero.
func (m *Model) hidControl(request byte, data []byte, length int) ([]byte, error) {
	switch request {
	case 9:
		return nil, m.hidWrite(data)
	case 1:
		if len(m.Output) == 0 {
			return make([]byte, length), nil
		}
		out := m.Output[0]
		clear(m.Output[:1])
		m.Output = m.Output[1:]
		return take(out, length), nil
	default:
		return nil, fmt.Errorf("unsupported HID request %02x", request)
	}
}
