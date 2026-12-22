---
type: article
title: "Windows VM Analysis and Testing Environment"
local: false
description: "Reproducible VirtualBox Windows 11 guest setup for USB/IP redirection, Frida instrumentation, and vendor software analysis."
tags:
  - windows
  - virtualbox
  - usbip
  - frida
  - environment
eager: short
---

# Windows VM Analysis and Testing Environment

## Overview

Most development and binary analysis in this repository runs natively on Linux. A Windows 11 guest VM is required only when executing or observing unmodified Windows binaries, kernel audio drivers, or Windows-side USB/IP clients:

- **Native Linux (no VM required):** Building and running the Rust/Slint controller (`hecate-g3wireless-controller`) and `jieli-flasher` CLI, static PE/MCU binary analysis (`radare2`, [[methodology/pe-static-analysis.md|PE static analysis]], [[methodology/jieli-mcu-analysis.md|Jieli MCU analysis]]), and Linux `vhci_hcd` synthetic flash testing ([[usbip/synthetic-usbip-lab.md|Synthetic USB/IP testing lab]]).
- **Windows 11 VM required:** Running the unmodified official Windows application (**HECATE** `1.1.43`, `HECATE.exe`, [[vendor/windows-hecate-manager.md|Windows HECATE manager]]), inspecting the host-side THX Spatial Audio gRPC service and APO (`ThxService` / `ThxV3APO.dll`, [[vendor/thx-spatial-apo-and-pipewire.md|THX Spatial APO and PipeWire]]), dynamic instrumentation with Frida ([[methodology/frida-pe-dynamic-analysis.md|Frida dynamic analysis]]), and running differential firmware-upgrade validation against `jl_firmware_upgrade_x64.dll` over USB/IP.

```text
 Linux Host                                  VirtualBox NAT (10.0.2.2)             Windows 11 Pro Guest
 ──────────                                  ─────────────────────────             ──────────────────────
 ssh / scp (127.0.0.1:18022) ───────────────► port forward :18022 -> :22 ─────────► OpenSSH (pwsh.exe)
 MCP client (127.0.0.1:18090) ──────────────► port forward :18090 -> :18090 ──────► winremote-mcp (optional)
 sing-usbip (:3240) ◄──────────────────────── guest connects to 10.0.2.2:3240 ◄──── usbip2_ude + HECATE.exe
 sing-usbip-synthetic (:3241) ◄────────────── guest connects to 10.0.2.2:3241 ◄──── windows_attach.py / flasher
```

## 1. Hypervisor and Virtual Hardware Configuration (VirtualBox)

Use VirtualBox `>= 7.2` with the following reference hardware profile:

| Subsystem | Setting | Requirement / Rationale |
|---|---|---|
| **Guest OS** | `Windows11_64` (Windows 11 Pro 64-bit) | Matches target vendor runtime and `usbip-win2` UDE driver |
| **CPU & Memory** | `4+` vCPUs (`12` recommended), `8–16` GiB RAM | `16384` MiB prevents paging during simultaneous Frida, Wireshark, and Qt GUI runs |
| **Firmware & Security** | EFI, UEFI Secure Boot, vTPM 2.0 | Required by Windows 11 installation and signed driver enforcement |
| **Display & Guest Additions** | `vboxsvga`, `256` MiB VRAM, Guest Additions | Enables clipboard, shared folders, and desktop resolution for GUI capture |
| **USB Controller** | xHCI enabled; OHCI/EHCI disabled; **empty USB Device Filters** | Prevents direct hypervisor passthrough from resetting BR28 dongles |

Apply the configuration with `VBoxManage` (substitute `<vm-name>`, such as `Windows11`, for your VM):

```sh
VBoxManage modifyvm "<vm-name>" \
    --ostype Windows11_64 \
    --cpus 12 --memory 16384 \
    --firmware efi --tpm-type 2.0 \
    --graphicscontroller vboxsvga --vram 256 \
    --usb off --usbehci off --usbxhci on
```

**USB Passthrough Isolation (Critical):** Keep VirtualBox USB Device Filters empty, and never attach `35BB:A21F` or `35BB:A220` via `VBoxManage controlvm "<vm-name>" usbattach` or persistent hypervisor filters. Direct hypervisor passthrough (Route A) forces an unconditional `USBDEVFS_RESET` and swallows `SET_CONFIGURATION`, which corrupts the BR28 dongle's `host_type == 1` classification ([[usbip/virtualbox-usb-passthrough-quirks.md|VirtualBox USB passthrough quirks]], [[firmware/usb-descriptor-host-classifier.md|Dongle USB descriptor quirk]]). All project USB devices enter the guest over TCP via USB/IP.

## 2. Host–Guest Networking and Port Architecture

Configure NIC 1 as VirtualBox NAT with localhost reachability enabled:

```sh
VBoxManage modifyvm "<vm-name>" --nic1 nat --nictype1 82540EM --nat-localhostreachable1 on
VBoxManage modifyvm "<vm-name>" --natpf1 "ssh,tcp,127.0.0.1,18022,,22"
VBoxManage modifyvm "<vm-name>" --natpf1 "winremote,tcp,127.0.0.1,18090,,18090"
```

The host and guest communicate across four TCP endpoints:

| Direction | Endpoint / Rule | Protocol | Purpose |
|---|---|---|---|
| **Host → Guest** | `127.0.0.1:18022 → :22` | SSH / SCP | Headless elevated `pwsh` execution and file transfer |
| **Host → Guest** | `127.0.0.1:18090 → :18090` | HTTP (MCP) | Optional `winremote-mcp` server for GUI automation |
| **Guest → Host** | `10.0.2.2:3240` | USB/IP (TCP) | Guest attaches to host `sing-usbip` exporting physical `35BB:A21F`, `35BB:A220`, or `4C4A:3442` ([[usbip/usb-redirection-survey.md\|USB redirection survey]]) |
| **Guest → Host** | `10.0.2.2:3241` | USB/IP (TCP) | Guest attaches to host `sing-usbip-synthetic` exporting `FAKEG3-app` or `FAKEG3-uboot` ([[usbip/synthetic-usbip-lab.md\|Synthetic USB/IP testing lab]]) |

## 3. Guest OS Provisioning and Headless Automation

### Base Tooling via `winget`

From an elevated PowerShell prompt inside the guest, install PowerShell 7, OpenSSH Preview, Python 3.13, `uv`, Wireshark, and standalone `USBPcap`:

```powershell
winget install --exact --id Microsoft.PowerShell
winget install --exact --id Microsoft.OpenSSH.Preview
winget install --exact --id Python.Python.3.13
winget install --exact --id Astral-sh.uv
winget install --exact --id WiresharkFoundation.Wireshark
```

Install the standalone `USBPcap` release alongside Wireshark so `C:/Program Files/USBPcap/USBPcapCMD.exe` is present for scriptable CLI USB captures.

### OpenSSH Server (`sshd`) with PowerShell 7 Default Shell

After installing `Microsoft.OpenSSH.Preview`, run the following commands in an elevated PowerShell prompt inside the guest to enable `sshd`, set `pwsh.exe` as the default shell, and authorize the host SSH public key for the administrator account:

```powershell
$pwshPath = (Get-Command pwsh.exe).Source
New-ItemProperty -Path "HKLM:\SOFTWARE\OpenSSH" -Name DefaultShell -Value $pwshPath -PropertyType String -Force

# Replace <host-ssh-pubkey> with the contents of your Linux host ~/.ssh/id_ed25519.pub
Set-Content -Path "C:/ProgramData/ssh/administrators_authorized_keys" -Value "<host-ssh-pubkey>" -Encoding ascii
icacls.exe $"C:/ProgramData/ssh/administrators_authorized_keys" /inheritance:r /grant '*S-1-5-32-544:F' /grant '*S-1-5-18:F' | Out-Null
if (-not (Get-NetFirewallRule -Name OpenSSH-Server-In-TCP -ErrorAction SilentlyContinue)) {
    New-NetFirewallRule -Name OpenSSH-Server-In-TCP `
        -Direction Inbound -Protocol TCP -LocalPort 22 -Action Allow | Out-Null
}

Set-Service -Name sshd -StartupType Automatic
Start-Service sshd
```

Verify from the Linux host that `ssh -o BatchMode=yes <guest-user>@localhost -p 18022` enters an elevated `pwsh` session without prompting for a password.

### Cross-Platform Non-Interactive Execution Pattern

To run multi-line PowerShell scripts from Linux without shell-quoting conflicts, encode the script as UTF-16LE Base64 and pass it to `-EncodedCommand`:

```js
const utf16leToBase64 = (str) => {
  let charCodes = [];
  for (let i = 0; i < str.length; i++) {
    let code = str.charCodeAt(i);
    charCodes.push(code & 0xff);
    charCodes.push((code >> 8) & 0xff);
  }
  let binaryString = String.fromCharCode.apply(null, charCodes);
  return btoa(binaryString);
}
const script = `
echo "Hello from Windows!"
`;
text(await tools.bash({command:`ssh -o BatchMode=yes <guest-user>@localhost -p 18022 pwsh -NoLogo -NoProfile -NonInteractive -OutputFormat Text -EncodedCommand "${utf16leToBase64(script)}"`,"timeout":15}));
```

For file transfers with `scp`, use forward-slash absolute Windows paths prefixed with a leading slash:

```sh
scp -P 18022 local-file.py "<guest-user>@localhost:/C:/Users/<guest-user>/hecate-controller-lab/"
```

### GUI Automation via `winremote-mcp`

When an analysis task requires clicking UI controls in `HECATE.exe`, run `winremote-mcp` inside the interactive desktop session. First, create a configuration file at `%USERPROFILE%/.config/winremote/winremote.toml` with an authentication token:

```toml
[server]
host         = "0.0.0.0"
port         = 18090
auth_key     = "<token>"

[security]
enable_tier3 = true
disable_tier2 = false
```

Then configure a Windows Scheduled Task triggered at user logon:

```powershell
conhost.exe --headless "uvx" winremote-mcp[ocr]
```

After that, configure the MCP client on the Linux host to connect to the guest `winremote-mcp` server:

```json
{
  "mcpServers": {
    "winremote": {
      "type": "http",
      "url": "http://localhost:18090/mcp",
      "headers": {
        "Authorization": "Bearer <token>"
      }
    }
  }
}
```

## 4. Guest USB/IP, Dynamic Analysis, and Wire Capture

### `usbip-win2` UDE Driver and `sing-usbip`

Install the signed `usbip-win2` client driver inside the guest so Device Manager registers `USBip 3.X Emulated Host Controller` (`usbip2_ude`, device interface GUID `{b4030c06-dc5f-4fcc-87eb-e5515a0935c0}`). Two workflows use this driver:

1. **Physical hardware redirection:** Confirm the Linux host USB enumeration quirk is active ([[hardware/linux-usb-enumeration-remediation.md|Linux USB enumeration remediation]], [[usbip/usb-redirection-survey.md|USB redirection survey]]), start `sing-usbip` on the host, and attach from an elevated guest PowerShell prompt:

   ```powershell
   sing-usbip run --client 10.0.2.2:3240 --device <vid:pid>
   ```

2. **Hardwareless synthetic testing:** Start `sing-usbip-synthetic` on the host and run [`windows_attach.py`](../usbip/synthetic-usbip-lab.assets/windows_attach.py) inside the guest to talk directly to the `usbip2_ude` IOCTL interface over `10.0.2.2:3241` ([[usbip/synthetic-usbip-lab.md|Synthetic USB/IP testing lab]]):

   ```powershell
   python windows_attach.py attach --mode <app|uboot> --host 10.0.2.2 --port 3241 --state state.json
   ```

### Dynamic Analysis

Install Frida and gRPC dependencies in the guest Python environment for Frida dynamic analysis:

```powershell
python -m pip install frida frida-tools grpcio protobuf
```

### Wire Capture

Use `USBPcapCMD.exe` and `tshark.exe` to capture USB traffic from the guest. Or you can capture on the Linux host.

## 5. Create Workstation-Local Records

You can optionally create git-ignored local notes (with `local: true` frontmatter per [[methodology/documentation-maintenance.md|Documentation maintenance]]) to record machine-specific usernames, SSH ports, or VM identifiers for local agent context injection ([[methodology/eager-context.md|Eager context injection]]).
