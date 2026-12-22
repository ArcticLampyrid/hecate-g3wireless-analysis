"""Attach or detach only the synthetic lab bus IDs through an installed UDE.

This script never installs drivers, starts services, captures hardware, or
detaches other ports. The TCP preflight probe runs on any platform; attaching
and detaching a port require Windows with the ``usbip2_ude`` driver.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import struct
import sys
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from socket import create_connection, socket

UDE_DEVICE_INTERFACE_GUID = bytes.fromhex("060c03b45fdccc4f87ebe5515a0935c0")
IOCTL_PLUGIN_HARDWARE = 0x0022E018
IOCTL_UNPLUG_HARDWARE = 0x0022E004
IOCTL_END_RECONNECT = 0x0022E014
ERROR_DEVICE_NOT_CONNECTED = 1167
USBIP_PROTOCOL_VERSION = 0x0111
OP_REQ_DEVLIST = 0x8005
OP_REP_DEVLIST = 0x0005

BUSID_PREFIX = "FAKEG3-"
DEFAULT_HOST = os.environ.get("SYNTHETIC_USBIP_HOST", "10.0.2.2")
DEFAULT_SERVICE = os.environ.get("SYNTHETIC_USBIP_PORT", "3241")
DEFAULT_TIMEOUT = 5.0
DEVICE_IDENTITIES = {"uboot": (0x4C4A, 0x3442), "app": (0x35BB, 0xA21F)}

DEVICE_LIST_HEADER = struct.Struct(">HHII")  # version, code, status, device count
DEVICE_RECORD_SIZE = 312
DEVICE_INTERFACE_SIZE = 4
DEVICE_RECORD_IDENTITY_OFFSET = 300  # idVendor and idProduct
DEVICE_RECORD_INTERFACE_COUNT_OFFSET = 311  # bNumInterfaces
SYNTHETIC_PATH_PREFIX = "/synthetic-only/"

LOCATION_RECORD_SIZE = 1100
RECONNECT_RECORD_SIZE = 1104
PLUGIN_RESPONSE = struct.Struct("<Ii")  # device id, assigned port
UNPLUG_REQUEST = struct.Struct("<Ii")  # structure size, port
UNPLUG_REQUEST_SIZE = UNPLUG_REQUEST.size
PORT_RANGE = range(1, 129)

GENERIC_READ = 0x80000000
GENERIC_WRITE = 0x40000000
FILE_SHARE_READ = 0x00000001
FILE_SHARE_WRITE = 0x00000002
OPEN_EXISTING = 3
INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value


@dataclass(frozen=True)
class SyntheticLocation:
    """One synthetic exporter endpoint and its expected USB identity."""

    host: str
    port: int
    busid: str
    vid: int
    pid: int

    @property
    def service(self) -> str:
        return str(self.port)


@dataclass(frozen=True)
class Controller:
    """Handle to the single installed virtual controller."""

    handle: int
    device_io_control: Callable[..., int]

    def ioctl(self, code: int, request: bytes, response_size: int) -> bytes:
        request_buffer = ctypes.create_string_buffer(request)
        response = ctypes.create_string_buffer(response_size)
        returned = ctypes.c_uint32()
        if not self.device_io_control(
            self.handle,
            code,
            request_buffer,
            len(request),
            response,
            response_size,
            ctypes.byref(returned),
            None,
        ):
            raise ctypes.WinError(ctypes.get_last_error())
        return response.raw[: returned.value]


class Guid(ctypes.Structure):
    _fields_ = [
        ("data1", ctypes.c_uint32),
        ("data2", ctypes.c_uint16),
        ("data3", ctypes.c_uint16),
        ("data4", ctypes.c_ubyte * 8),
    ]


def require_windows(action: str) -> None:
    if sys.platform != "win32":
        raise RuntimeError(
            f"{action} requires Windows; use 'preflight' to verify the exporter over TCP"
        )


def interface_path() -> str:
    """Return the device interface of the single installed usbip2_ude controller."""
    from ctypes import wintypes

    cfgmgr32 = ctypes.WinDLL("cfgmgr32")
    guid = Guid.from_buffer_copy(UDE_DEVICE_INTERFACE_GUID)
    interface_size = wintypes.ULONG()
    get_size = cfgmgr32.CM_Get_Device_Interface_List_SizeW
    get_size.argtypes = [
        ctypes.POINTER(wintypes.ULONG),
        ctypes.POINTER(Guid),
        wintypes.LPCWSTR,
        wintypes.ULONG,
    ]
    get_size.restype = wintypes.ULONG
    result = get_size(ctypes.byref(interface_size), ctypes.byref(guid), None, 0)
    if result != 0 or interface_size.value <= 1:
        raise RuntimeError("Installed usbip2_ude interface unavailable; no automatic installation")
    buffer = ctypes.create_unicode_buffer(interface_size.value)
    get_list = cfgmgr32.CM_Get_Device_Interface_ListW
    get_list.argtypes = [
        ctypes.POINTER(Guid),
        wintypes.LPCWSTR,
        wintypes.LPWSTR,
        wintypes.ULONG,
        wintypes.ULONG,
    ]
    get_list.restype = wintypes.ULONG
    if get_list(ctypes.byref(guid), None, buffer, interface_size.value, 0) != 0:
        raise RuntimeError("usbip2_ude interface enumeration failed")
    paths = [path for path in buffer[:].split("\0") if path]
    if len(paths) != 1:
        raise RuntimeError("Ambiguous virtual controller; detach extra synthetic targets")
    return paths[0]


@contextmanager
def open_controller() -> Iterator[Controller]:
    """Open the virtual controller interface and guarantee ``CloseHandle``."""
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    create_file = kernel32.CreateFileW
    create_file.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    ]
    create_file.restype = wintypes.HANDLE
    handle = create_file(
        interface_path(),
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        None,
        OPEN_EXISTING,
        0,
        None,
    )
    if handle == INVALID_HANDLE_VALUE:
        raise ctypes.WinError(ctypes.get_last_error())
    device_io_control = kernel32.DeviceIoControl
    device_io_control.argtypes = [
        wintypes.HANDLE,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        ctypes.c_void_p,
    ]
    device_io_control.restype = wintypes.BOOL
    close_handle = kernel32.CloseHandle
    close_handle.argtypes = [wintypes.HANDLE]
    close_handle.restype = wintypes.BOOL
    try:
        yield Controller(handle=handle, device_io_control=device_io_control)
    finally:
        close_handle(handle)


def read_exact(connection: socket, length: int) -> bytes:
    result = b""
    while len(result) < length:
        piece = connection.recv(length - len(result))
        if not piece:
            raise RuntimeError("Truncated synthetic exporter response")
        result += piece
    return result


def field_text(field: bytes) -> str:
    """Decode one NUL-terminated ASCII wire field."""
    return field.split(b"\0", 1)[0].decode()


def preflight(location: SyntheticLocation, timeout: float = DEFAULT_TIMEOUT) -> dict[str, object]:
    """Verify the exporter inventory over TCP before any driver attach."""
    with create_connection((location.host, location.port), timeout=timeout) as connection:
        connection.sendall(struct.pack(">HHI", USBIP_PROTOCOL_VERSION, OP_REQ_DEVLIST, 0))
        header = DEVICE_LIST_HEADER.unpack(read_exact(connection, DEVICE_LIST_HEADER.size))
        if header != (USBIP_PROTOCOL_VERSION, OP_REP_DEVLIST, 0, 1):
            raise RuntimeError(f"Unexpected exporter inventory: {header}")
        record = read_exact(connection, DEVICE_RECORD_SIZE)
        path = field_text(record[:256])
        busid = field_text(record[256:288])
        vid, pid = struct.unpack_from(">HH", record, DEVICE_RECORD_IDENTITY_OFFSET)
        interface_count = record[DEVICE_RECORD_INTERFACE_COUNT_OFFSET]
        read_exact(connection, interface_count * DEVICE_INTERFACE_SIZE)
    if busid != location.busid:
        raise RuntimeError(f"Exporter advertises {busid!r}, not {location.busid!r}")
    if not path.startswith(SYNTHETIC_PATH_PREFIX):
        raise RuntimeError(f"Exporter path {path!r} is not isolated to the synthetic lab")
    if (vid, pid) != (location.vid, location.pid):
        raise RuntimeError(
            f"Exporter identity {vid:04X}:{pid:04X} "
            f"does not match {location.vid:04X}:{location.pid:04X}"
        )
    return {"path": path, "busid": busid, "vid": vid, "pid": pid}


def location_record(location: SyntheticLocation, size: int) -> bytes:
    """Build the UDE plugin or reconnect request for one exact location."""
    record = bytearray(size)
    struct.pack_into("<I", record, 0, size)
    for offset, value, capacity in (
        (8, location.busid, 32),
        (40, location.service, 32),
        (72, location.host, 1025),
    ):
        encoded = value.encode("ascii")
        if len(encoded) >= capacity:
            raise ValueError(f"location field exceeds {capacity} bytes: {value!r}")
        record[offset : offset + len(encoded)] = encoded
    return bytes(record)


def attach(
    location: SyntheticLocation,
    state_path: Path,
    timeout: float = DEFAULT_TIMEOUT,
) -> dict[str, object]:
    require_windows("Port attach")
    if state_path.exists():
        raise RuntimeError(f"State path already exists; do not reuse stale ports: {state_path}")
    proof = preflight(location, timeout)
    with open_controller() as controller:
        response = controller.ioctl(
            IOCTL_PLUGIN_HARDWARE,
            location_record(location, LOCATION_RECORD_SIZE),
            PLUGIN_RESPONSE.size,
        )
        _, port = PLUGIN_RESPONSE.unpack(response)
        if port not in PORT_RANGE:
            raise RuntimeError(f"Virtual controller assigned an invalid port: {port}")
    proof |= {"host": location.host, "service": location.service, "port": port, "detached": False}
    state_path.write_text(json.dumps(proof, indent=2) + "\n")
    return proof


def detach(location: SyntheticLocation, state_path: Path) -> dict[str, object]:
    require_windows("Port detach")
    if not state_path.exists():
        raise RuntimeError(f"State file missing: {state_path}")
    proof = json.loads(state_path.read_text())
    recorded = (str(proof.get("host")), str(proof.get("service")), proof.get("busid"))
    if recorded != (location.host, location.service, location.busid):
        raise RuntimeError("State was recorded for a different synthetic location")
    if proof.get("detached"):
        raise RuntimeError("Synthetic port is already detached")
    port = proof.get("port")
    if not isinstance(port, int) or port not in PORT_RANGE:
        raise RuntimeError(f"Recorded port is outside the virtual controller range: {port!r}")
    with open_controller() as controller:
        # Cancel reconnect attempts only for our exact location, never every location.
        controller.ioctl(
            IOCTL_END_RECONNECT,
            location_record(location, RECONNECT_RECORD_SIZE),
            RECONNECT_RECORD_SIZE,
        )
        try:
            controller.ioctl(
                IOCTL_UNPLUG_HARDWARE,
                UNPLUG_REQUEST.pack(UNPLUG_REQUEST_SIZE, port),
                0,
            )
        except OSError as error:
            if error.winerror != ERROR_DEVICE_NOT_CONNECTED:
                raise
    proof["detached"] = True
    state_path.write_text(json.dumps(proof, indent=2) + "\n")
    return proof


def hex_word(value: str) -> int:
    try:
        word = int(value, 16)
    except ValueError:
        raise argparse.ArgumentTypeError(f"not a hexadecimal word: {value!r}") from None
    if not 0 <= word <= 0xFFFF:
        raise argparse.ArgumentTypeError(f"hexadecimal word outside 0000..FFFF: {value!r}")
    return word


def parse_args() -> tuple[argparse.ArgumentParser, argparse.Namespace, SyntheticLocation]:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("attach", "detach", "preflight"))
    parser.add_argument("--host", default=DEFAULT_HOST, help="exporter host")
    parser.add_argument(
        "--port",
        "--service",
        dest="service",
        type=int,
        default=DEFAULT_SERVICE,
        help="exporter USB/IP TCP port",
    )
    parser.add_argument("--busid", help="bus ID override; defaults to FAKEG3-<mode>")
    parser.add_argument("--mode", choices=("app", "uboot"), default="uboot")
    parser.add_argument("--vid", type=hex_word, help="expected VID in hex, for example 35BB")
    parser.add_argument("--pid", type=hex_word, help="expected PID in hex, for example A21F")
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT,
        help="TCP preflight timeout in seconds",
    )
    parser.add_argument(
        "--state",
        type=Path,
        help="port state file; required for attach and detach",
    )
    args = parser.parse_args()
    if args.action != "preflight" and args.state is None:
        parser.error(f"{args.action} requires --state")
    default_vid, default_pid = DEVICE_IDENTITIES[args.mode]
    location = SyntheticLocation(
        host=args.host,
        port=args.service,
        busid=args.busid or BUSID_PREFIX + args.mode,
        vid=args.vid if args.vid is not None else default_vid,
        pid=args.pid if args.pid is not None else default_pid,
    )
    return parser, args, location


def main() -> int:
    _, args, location = parse_args()
    try:
        match args.action:
            case "preflight":
                result = preflight(location, args.timeout)
            case "attach":
                result = attach(location, args.state, args.timeout)
            case "detach":
                result = detach(location, args.state)
    except (RuntimeError, OSError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    print(json.dumps(result))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
