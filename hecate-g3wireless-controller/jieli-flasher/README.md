# jieli-flasher

A standalone, cross-platform command-line utility for **Linux and Windows** to inspect and update firmware on supported Jieli-based USB devices—no proprietary Windows updater required.

## Highlights

- **17 Supported Device Families Built In** — Comes ready to use with support for 17 Jieli USB device families packed directly into a single binary.
- **Zero External Dependencies** — Runs as a lightweight, self-contained executable with structured JSON output for easy scripting and automation.
- **Pre-Flash Verification & Safe Dry-Run Mode** — Validate `.ufw` firmware packages offline and run a non-destructive `--inspect-only` check against your connected device before writing any data.
- **Native Cross-Platform Support** — Works seamlessly on both **Linux** and **Windows**.

## Quick Start

### Build

```sh
cd hecate-g3wireless-controller/jieli-flasher
cargo build --release
```

### Usage Examples

```sh
# 1. List connected USB update-mode devices
jieli-flasher list

# 2. Inspect and validate a firmware package offline
jieli-flasher inspect firmware.ufw

# 3. Run a safe dry-run check against a device (no erase or write)
jieli-flasher flash --device /dev/sg1 --ufw firmware.ufw --inspect-only

# 4. Flash firmware to a selected device (Linux & Windows)
jieli-flasher flash --device /dev/sg1 --ufw firmware.ufw
jieli-flasher.exe flash --device E: --ufw firmware.ufw
```

> **Permissions Note:** Updating a device requires write access to the target USB storage device (for example, via the one-click **Linux USB Compatibility** setup in the [desktop controller](../README.md) on Linux, or an Administrator terminal on Windows).

## Safety Notice & Technical Docs

`jieli-flasher` is an independent, unofficial open-source tool. Always ensure the firmware package you flash is intended for your exact device model, and do not disconnect the device during an active update.

For the complete CLI option reference, output schema, and architecture details, see the [Jieli Flasher CLI Specification](../../docs/controller/jieli-flasher-cli-specification.md).
