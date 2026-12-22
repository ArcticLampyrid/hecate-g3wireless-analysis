// Synthetic-only sing-usbip device. The USB model and transport are both Go.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"maps"
	"net"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"syscall"
	"time"

	usbip "github.com/sagernet/sing-usbip"
	M "github.com/sagernet/sing/common/metadata"

	"hecate-virtual-usb/internal/jieli"
	"hecate-virtual-usb/internal/lab"
)

type logger struct {
	mu   sync.Mutex
	file *os.File
	seq  int
	err  error
}

func (l *logger) emit(name string, fields map[string]any) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.err != nil {
		return
	}
	l.seq++
	row := map[string]any{"seq": l.seq, "time_ns": time.Now().UnixNano(), "event": name}
	maps.Copy(row, fields)
	if l.err = json.NewEncoder(l.file).Encode(row); l.err == nil {
		l.err = l.file.Sync()
	}
}

type options struct {
	mode, busID, out string
	listen           M.Socksaddr
	config           lab.ModelConfig
}

func parseOptions(args []string) (options, error) {
	var o options
	f := flag.NewFlagSet("sing-usbip-synthetic", flag.ContinueOnError)
	f.StringVar(&o.mode, "mode", "uboot", "app or uboot")
	port := f.Uint("port", 3241, "loopback USB/IP port")
	listen := f.String("listen", "", "USB/IP host:port (overrides --port)")
	f.StringVar(&o.busID, "busid", "", "USB/IP bus ID (default FAKEG3-<mode>)")
	f.StringVar(&o.out, "out", "", "required directory for JSONL and snapshots")
	preset := f.String("preset", "", "default, headset or dongle")
	path := f.String("device-config", "", "exporter-side JSON configuration")
	family := f.String("family", "", "chip family, e.g. br28")
	vid := f.String("vid", "", "product record VID")
	pid := f.String("pid", "", "product record PID")
	alignment := f.Int("alignment", 0, "product record alignment: 0, 256 or 4096")
	jedec := f.String("jedec-id", "", "JEDEC ID, decimal or 0x-prefixed hex")
	limit := f.Uint("transfer-limit", 0, "reported transfer buffer size in bytes")
	if err := f.Parse(args); err != nil {
		return o, err
	}
	if f.NArg() != 0 {
		return o, fmt.Errorf("unexpected positional arguments: %v", f.Args())
	}
	if o.out == "" {
		return o, fmt.Errorf("--out is required")
	}
	if o.busID == "" {
		o.busID = "FAKEG3-" + o.mode
	}
	if len(o.busID) >= len(usbip.DeviceInfoTruncated{}.BusID) || strings.ContainsRune(o.busID, 0) {
		return o, fmt.Errorf("invalid --busid: must fit in 31 bytes without NUL")
	}
	addr := *listen
	if addr == "" {
		addr = fmt.Sprintf("127.0.0.1:%d", *port)
	}
	host, p, err := net.SplitHostPort(addr)
	if err != nil {
		return o, fmt.Errorf("listen address: %w", err)
	}
	n, err := strconv.ParseUint(p, 10, 16)
	if err != nil || n == 0 {
		return o, fmt.Errorf("listen port %q must be in 1..65535", p)
	}
	if host == "" {
		host = "0.0.0.0"
	}
	o.listen = M.ParseSocksaddrHostPort(host, uint16(n))
	if !o.listen.IsValid() {
		return o, fmt.Errorf("invalid listen host %q", host)
	}

	o.config, err = lab.Preset(*preset)
	if err != nil {
		return o, err
	}
	if *path != "" {
		file, err := os.Open(*path)
		if err != nil {
			return o, err
		}
		defer file.Close()
		d := json.NewDecoder(file)
		d.DisallowUnknownFields()
		if err := d.Decode(&o.config); err != nil {
			return o, fmt.Errorf("%s: %w", *path, err)
		}
		if d.Decode(new(any)) != io.EOF {
			return o, fmt.Errorf("%s: unexpected trailing device configuration", *path)
		}
	}
	// Only flags supplied by the caller replace preset or JSON fields, including explicit zero.
	f.Visit(func(v *flag.Flag) {
		switch v.Name {
		case "family":
			o.config.Family = *family
		case "vid":
			o.config.VID = *vid
		case "pid":
			o.config.PID = *pid
		case "alignment":
			o.config.Alignment = *alignment
		case "jedec-id":
			if id, e := lab.ParseJEDECID(*jedec); e != nil {
				err = fmt.Errorf("--jedec-id: %w", e)
			} else {
				o.config.JEDECID = id
			}
		case "transfer-limit":
			if uint64(*limit) > 1<<32-1 {
				err = fmt.Errorf("--transfer-limit exceeds uint32")
			} else {
				o.config.TransferLimit = uint32(*limit)
			}
		}
	})
	return o, err
}

func run(args []string) error {
	o, err := parseOptions(args)
	if err != nil {
		return err
	}
	log := new(logger)
	model, err := lab.NewConfiguredModel(o.mode, o.config, log.emit)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(o.out, 0700); err != nil {
		return err
	}
	log.file, err = os.OpenFile(filepath.Join(o.out, "transactions.jsonl"), os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0600)
	if err != nil {
		return err
	}
	defer log.file.Close()
	log.emit("model_start", map[string]any{"mode": o.mode, "family": model.Config.Family, "opaque_hash": model.Config.OpaqueHash, "physical_backend": false})
	host := usbip.NewDynamicHost(nil)
	entry := usbip.DeviceEntry{Serial: lab.Serial, Product: strings.ToUpper(model.Config.Family) + " UBOOT FAKE ONLY"}
	info := &entry.Info
	copy(info.BusID[:], o.busID)
	copy(info.Path[:], "/synthetic-only/"+o.busID)
	info.BusNum = 99
	info.DevNum = 1
	info.Speed = usbip.SpeedHigh
	info.BCDDevice = 0x100
	info.BConfigurationValue = 1
	info.BNumConfigurations = 1
	if o.mode == "uboot" {
		info.IDVendor = 0x4c4a
		info.IDProduct = 0x3442
	} else {
		info.IDVendor = 0x35bb
		info.IDProduct = 0xa21f
		entry.Product = "HECATE G3 FAKE ONLY"
	}
	entry.Interfaces = lab.Interfaces(o.mode)
	info.BNumInterfaces = uint8(len(entry.Interfaces))
	if _, err = host.AddDevice(usbip.ProvidedDeviceInfo{Entry: entry, StableID: lab.Serial}, model); err != nil {
		return err
	}

	ctx, cancel := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer cancel()
	service, err := usbip.NewDynamicServerService(ctx, usbip.ServerOptions{ListenAddress: o.listen}, host)
	if err != nil {
		return err
	}
	if err = service.Start(); err != nil {
		return err
	}
	fmt.Println("Synthetic-only Go sing-usbip listening", service.ListenAddr())
	<-ctx.Done()
	closeErr := service.Close()
	ram, flash := model.Snapshots()
	ramErr := os.WriteFile(filepath.Join(o.out, "synthetic-ram.bin"), ram, 0600)
	flashErr := os.WriteFile(filepath.Join(o.out, "synthetic-flash.bin"), flash, 0600)
	log.emit("model_stop", map[string]any{"flash_sha256": jieli.Hash(flash)})
	log.mu.Lock()
	defer log.mu.Unlock()
	return errors.Join(closeErr, ramErr, flashErr, log.err)
}

func main() {
	if err := run(os.Args[1:]); err != nil && !errors.Is(err, flag.ErrHelp) {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
