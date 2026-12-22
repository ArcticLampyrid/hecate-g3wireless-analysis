package lab

import (
	"fmt"
	"slices"
	"sync"
	"time"

	usbip "github.com/sagernet/sing-usbip"
	"hecate-virtual-usb/internal/jieli"
)

type Event func(name string, fields map[string]any)
type Model struct {
	mu         sync.Mutex
	family     jieli.Family
	sequence   uint32
	Mode       string
	Emit       Event
	Disk       []byte
	RAM        []byte
	Flash      []byte
	Crypto     *jieli.Session
	Loader     bool
	Opaque     []byte
	Sense      []byte
	Output     [][]byte
	CBW        *cbw
	OutData    []byte
	scsiSeen   map[byte]bool
	Transition bool
	Settings   map[byte]byte
	Config     ModelConfig
}

func NewModel(mode string, emit Event) (*Model, error) {
	return NewConfiguredModel(mode, ModelConfig{}, emit)
}

func NewConfiguredModel(mode string, config ModelConfig, emit Event) (*Model, error) {
	if !validMode(mode) {
		return nil, fmt.Errorf("unsupported personality %q", mode)
	}
	family, err := config.prepare()
	if err != nil {
		return nil, err
	}
	return &Model{
		Mode: mode, Emit: emit, Config: config, family: family,
		Disk: fatDisk(), RAM: make([]byte, 0x20000), Flash: slices.Repeat([]byte{0xff}, config.FlashSize),
		Sense:    []byte{0x70, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0},
		scsiSeen: map[byte]bool{},
		Settings: map[byte]byte{hidPromptVolume: 7, hidAutoOff: 10, hidSound: 0, hidConnection: 2},
	}, nil
}
func (m *Model) event(name string, fields map[string]any) {
	if m.Emit != nil {
		m.Emit(name, fields)
	}
}
func (m *Model) push(data []byte) { m.Output = append(m.Output, slices.Clone(data)) }
func (m *Model) Submit(req usbip.URBRequest) usbip.URBResponse {
	m.mu.Lock()
	defer m.mu.Unlock()
	if req.Command.NumberOfPackets > 0 || req.Command.TransferBufferLength < 0 || req.Command.TransferBufferLength > MaxTransfer {
		return usbip.URBResponse{Status: -22}
	}
	dir := req.Command.Header.Direction
	ep := req.Endpoint
	length := int(req.Command.TransferBufferLength)
	var data []byte
	var err error
	switch {
	case ep == 0 || ep == 0x80:
		data, err = m.control(req.Command.Setup[:], req.Buffer, length)
	case ep == 2 && dir == usbip.USBIPDirOut:
		if m.Mode == "app" {
			err = m.hidWrite(req.Buffer)
		} else {
			err = m.bulkOut(req.Buffer)
		}
	case ep == 0x82 && dir == usbip.USBIPDirIn:
		if len(m.Output) > 0 {
			data = m.Output[0]
			if len(data) > length {
				m.Output[0] = data[length:]
				data = data[:length]
			} else {
				clear(m.Output[:1])
				m.Output = m.Output[1:]
			}
		} else {
			// HID IN polling with no queued report must not become a busy loop.
			// A real device would wait for an interrupt report; the bounded delay
			// keeps the synthetic server responsive without fabricating data.
			time.Sleep(25 * time.Millisecond)
			data = make([]byte, length)
		}
	default:
		err = fmt.Errorf("unsupported endpoint 0x%02x direction %d", ep, dir)
	}
	if err != nil {
		m.event("urb_rejected", map[string]any{"endpoint": ep, "reason": err.Error()})
		return usbip.URBResponse{Status: -32}
	}
	actual := int32(len(req.Buffer))
	if dir == usbip.USBIPDirIn {
		actual = int32(len(data))
	}
	fields := map[string]any{"endpoint": ep, "direction": dir, "requested": length, "actual": actual, "status": 0}
	if ep == 0 || ep == 0x80 {
		// Setup bytes make control-transfer failures diagnosable from the transcript.
		fields["setup"] = fmt.Sprintf("%x", req.Command.Setup)
	}
	m.event("urb", fields)
	if dir == usbip.USBIPDirIn {
		return usbip.URBResponse{Status: 0, ActualLength: actual, Buffer: data}
	}
	return usbip.URBResponse{Status: 0, ActualLength: actual}
}
func (m *Model) AbortEndpoint(endpoint uint8) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.Output = nil
	return nil
}

// SCSIExchange exposes standard inquiry and vendor commands without BOT framing.
// It uses the same synthetic SCSI implementation as the USB/IP device.
func (m *Model) SCSIExchange(cdb, data []byte, responseLength int) ([]byte, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.scsi(cdb, data, responseLength, responseLength > 0)
}

// VendorExchange exposes the model vendor channel to lab clients.
// It is a synthetic transport adapter; it does not access physical USB.
func (m *Model) VendorExchange(raw, data []byte, responseLength int) ([]byte, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.vendor(raw, data, responseLength, responseLength > 0)
}
func (m *Model) Snapshots() ([]byte, []byte) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return slices.Clone(m.RAM), slices.Clone(m.Flash)
}
