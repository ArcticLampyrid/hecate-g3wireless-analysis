"""Send one vendor HID frame to a synthetic lab collection and print the reply.

The probe opens a HID collection by its hardware path substring (for example
``mi_03&col02``), writes one 64-byte report, and waits for one input report. It
never installs drivers, never opens a physical device, and refuses a substring
that matches zero or several collections.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import sys
from ctypes import wintypes  # noqa: N812
from dataclasses import dataclass
from functools import cache

HID_DEVICE_INTERFACE_GUID = "{4D1E55B2-F16F-11CF-88CB-001111000030}"
DEVICE_INSTANCE_ID_KEY = "{78C34FC8-104A-4ACA-9EA4-524D52996E57}", 256
DIGCF_PRESENT = 0x02
DIGCF_DEVICEINTERFACE = 0x10
GENERIC_READ = 0x80000000
GENERIC_WRITE = 0x40000000
FILE_SHARE_READ = 0x00000001
FILE_SHARE_WRITE = 0x00000002
OPEN_EXISTING = 3
FILE_FLAG_OVERLAPPED = 0x40000000
ERROR_IO_PENDING = 997
ERROR_NO_MORE_ITEMS = 259
HIDP_STATUS_SUCCESS = 0x00110000
INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
REPORT_SIZE = 64
DEFAULT_TIMEOUT = 1.0
# SP_DEVICE_INTERFACE_DETAIL_DATA_W.cbSize is 6 on 32-bit and 8 on 64-bit Windows.
DETAIL_SIZE = 8 if ctypes.sizeof(ctypes.c_void_p) == 8 else 6


class Guid(ctypes.Structure):
    _fields_ = [
        ("Data1", wintypes.DWORD),
        ("Data2", wintypes.WORD),
        ("Data3", wintypes.WORD),
        ("Data4", ctypes.c_ubyte * 8),
    ]


class DevicePropertyKey(ctypes.Structure):
    _fields_ = [("fmtid", Guid), ("pid", wintypes.DWORD)]


class SpDeviceInfoData(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD),
        ("ClassGuid", Guid),
        ("DevInst", wintypes.DWORD),
        ("Reserved", ctypes.c_size_t),
    ]


class SpDeviceInterfaceData(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD),
        ("InterfaceClassGuid", Guid),
        ("Flags", wintypes.DWORD),
        ("Reserved", ctypes.c_size_t),
    ]


class HidpCaps(ctypes.Structure):
    _fields_ = [
        ("Usage", wintypes.USHORT),
        ("UsagePage", wintypes.USHORT),
        ("InputReportByteLength", wintypes.USHORT),
        ("OutputReportByteLength", wintypes.USHORT),
        ("FeatureReportByteLength", wintypes.USHORT),
        ("Reserved", wintypes.USHORT * 17),
        ("NumberLinkCollectionNodes", wintypes.USHORT),
        ("NumberInputButtonCaps", wintypes.USHORT),
        ("NumberInputValueCaps", wintypes.USHORT),
        ("NumberInputDataIndices", wintypes.USHORT),
        ("NumberOutputButtonCaps", wintypes.USHORT),
        ("NumberOutputValueCaps", wintypes.USHORT),
        ("NumberOutputDataIndices", wintypes.USHORT),
        ("NumberFeatureButtonCaps", wintypes.USHORT),
        ("NumberFeatureValueCaps", wintypes.USHORT),
        ("NumberFeatureDataIndices", wintypes.USHORT),
    ]


class Overlapped(ctypes.Structure):
    _fields_ = [
        ("Internal", ctypes.c_size_t),
        ("InternalHigh", ctypes.c_size_t),
        ("Offset", wintypes.DWORD),
        ("OffsetHigh", wintypes.DWORD),
        ("hEvent", wintypes.HANDLE),
    ]


@dataclass(frozen=True)
class Collection:
    """One present HID collection and the report sizes it declares."""

    instance_id: str
    path: str
    usage_page: int
    usage: int
    input_bytes: int
    output_bytes: int


@cache
def kernel32() -> ctypes.WinDLL:
    library = ctypes.WinDLL("kernel32", use_last_error=True)
    library.CreateFileW.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.c_void_p,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    ]
    library.CreateFileW.restype = wintypes.HANDLE
    library.WriteFile.argtypes = [
        wintypes.HANDLE,
        ctypes.c_char_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        ctypes.POINTER(Overlapped),
    ]
    library.WriteFile.restype = wintypes.BOOL
    library.ReadFile.argtypes = library.WriteFile.argtypes
    library.ReadFile.restype = wintypes.BOOL
    library.GetOverlappedResult.argtypes = [
        wintypes.HANDLE,
        ctypes.POINTER(Overlapped),
        ctypes.POINTER(wintypes.DWORD),
        wintypes.BOOL,
    ]
    library.GetOverlappedResult.restype = wintypes.BOOL
    library.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    library.WaitForSingleObject.restype = wintypes.DWORD
    library.CancelIoEx.argtypes = [wintypes.HANDLE, ctypes.POINTER(Overlapped)]
    library.CancelIoEx.restype = wintypes.BOOL
    library.CreateEventW.argtypes = [ctypes.c_void_p, wintypes.BOOL, wintypes.BOOL, wintypes.LPCWSTR]
    library.CreateEventW.restype = wintypes.HANDLE
    library.CloseHandle.argtypes = [wintypes.HANDLE]
    library.CloseHandle.restype = wintypes.BOOL
    return library


def require_windows() -> None:
    if sys.platform != "win32":
        raise RuntimeError("the HID probe requires Windows")


def guid_from_text(text: str) -> Guid:
    guid = Guid()
    if ctypes.WinDLL("ole32").CLSIDFromString(ctypes.c_wchar_p(text), ctypes.byref(guid)) != 0:
        raise RuntimeError(f"invalid GUID {text!r}")
    return guid


def open_device(path: str, access: int = GENERIC_READ | GENERIC_WRITE, flags: int = 0) -> int:
    """Open one HID collection and return its handle."""
    handle = kernel32().CreateFileW(
        path,
        access,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        None,
        OPEN_EXISTING,
        flags,
        None,
    )
    if handle == INVALID_HANDLE_VALUE:
        raise ctypes.WinError(ctypes.get_last_error())
    return handle


def report_sizes(path: str) -> tuple[int, int, int, int]:
    """Return usage page, usage, input bytes, and output bytes of one collection."""
    hid = ctypes.WinDLL("hid", use_last_error=True)
    # A zero-access handle is enough for the pre-parsed data and avoids competing
    # with the system for exclusive collections such as keyboards.
    handle = open_device(path, access=0)
    try:
        preparsed = ctypes.c_void_p()
        if not hid.HidD_GetPreparsedData(wintypes.HANDLE(handle), ctypes.byref(preparsed)):
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            caps = HidpCaps()
            if hid.HidP_GetCaps(preparsed, ctypes.byref(caps)) != HIDP_STATUS_SUCCESS:
                raise RuntimeError(f"HidP_GetCaps rejected {path}")
        finally:
            hid.HidD_FreePreparsedData(preparsed)
    finally:
        kernel32().CloseHandle(handle)
    return caps.UsagePage, caps.Usage, caps.InputReportByteLength, caps.OutputReportByteLength


def collections() -> list[Collection]:
    """Enumerate the present HID collections of the machine."""
    setupapi = ctypes.WinDLL("setupapi", use_last_error=True)
    setupapi.SetupDiGetClassDevsW.argtypes = [
        ctypes.POINTER(Guid),
        wintypes.LPCWSTR,
        wintypes.HWND,
        wintypes.DWORD,
    ]
    setupapi.SetupDiGetClassDevsW.restype = wintypes.HANDLE
    setupapi.SetupDiEnumDeviceInterfaces.argtypes = [
        wintypes.HANDLE,
        ctypes.POINTER(SpDeviceInfoData),
        ctypes.POINTER(Guid),
        wintypes.DWORD,
        ctypes.POINTER(SpDeviceInterfaceData),
    ]
    setupapi.SetupDiEnumDeviceInterfaces.restype = wintypes.BOOL
    setupapi.SetupDiGetDeviceInterfaceDetailW.argtypes = [
        wintypes.HANDLE,
        ctypes.POINTER(SpDeviceInterfaceData),
        ctypes.c_void_p,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        ctypes.POINTER(SpDeviceInfoData),
    ]
    setupapi.SetupDiGetDeviceInterfaceDetailW.restype = wintypes.BOOL
    setupapi.SetupDiGetDevicePropertyW.argtypes = [
        wintypes.HANDLE,
        ctypes.POINTER(SpDeviceInfoData),
        ctypes.POINTER(DevicePropertyKey),
        ctypes.POINTER(wintypes.DWORD),
        ctypes.POINTER(ctypes.c_ubyte),
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        wintypes.DWORD,
    ]
    setupapi.SetupDiGetDevicePropertyW.restype = wintypes.BOOL
    setupapi.SetupDiDestroyDeviceInfoList.argtypes = [wintypes.HANDLE]
    setupapi.SetupDiDestroyDeviceInfoList.restype = wintypes.BOOL

    interface_class = guid_from_text(HID_DEVICE_INTERFACE_GUID)
    instance_key = DevicePropertyKey(guid_from_text(DEVICE_INSTANCE_ID_KEY[0]), DEVICE_INSTANCE_ID_KEY[1])
    handle = setupapi.SetupDiGetClassDevsW(
        ctypes.byref(interface_class), None, None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE
    )
    if handle == INVALID_HANDLE_VALUE:
        raise ctypes.WinError(ctypes.get_last_error())
    found: list[Collection] = []
    try:
        index = 0
        while True:
            interface = SpDeviceInterfaceData()
            interface.cbSize = ctypes.sizeof(SpDeviceInterfaceData)
            if not setupapi.SetupDiEnumDeviceInterfaces(
                handle, None, ctypes.byref(interface_class), index, ctypes.byref(interface)
            ):
                error = ctypes.get_last_error()
                if error == ERROR_NO_MORE_ITEMS:
                    break
                raise ctypes.WinError(error)
            index += 1
            required = wintypes.DWORD()
            setupapi.SetupDiGetDeviceInterfaceDetailW(
                handle, ctypes.byref(interface), None, 0, ctypes.byref(required), None
            )
            # The detail structure starts with its own 32-bit size field, then the
            # NUL-terminated wide device path.
            buffer = ctypes.create_string_buffer(required.value)
            ctypes.memmove(buffer, ctypes.byref(wintypes.DWORD(DETAIL_SIZE)), ctypes.sizeof(wintypes.DWORD))
            device_info = SpDeviceInfoData()
            device_info.cbSize = ctypes.sizeof(SpDeviceInfoData)
            if not setupapi.SetupDiGetDeviceInterfaceDetailW(
                handle, ctypes.byref(interface), buffer, required.value, None, ctypes.byref(device_info)
            ):
                raise ctypes.WinError(ctypes.get_last_error())
            path = ctypes.wstring_at(ctypes.addressof(buffer) + ctypes.sizeof(wintypes.DWORD))
            instance = ctypes.create_unicode_buffer(256)
            instance_type = wintypes.DWORD()
            instance_size = wintypes.DWORD()
            if not setupapi.SetupDiGetDevicePropertyW(
                handle,
                ctypes.byref(device_info),
                ctypes.byref(instance_key),
                ctypes.byref(instance_type),
                ctypes.cast(instance, ctypes.POINTER(ctypes.c_ubyte)),
                ctypes.sizeof(instance),
                ctypes.byref(instance_size),
                0,
            ):
                raise ctypes.WinError(ctypes.get_last_error())
            found.append(Collection(str(instance.value), path, *report_sizes(path)))
    finally:
        setupapi.SetupDiDestroyDeviceInfoList(handle)
    return found


def read_report(handle: int, timeout: float) -> bytes:
    """Read one input report through the interrupt IN pipe, or return empty."""
    event = kernel32().CreateEventW(None, True, False, None)
    try:
        overlapped = Overlapped()
        overlapped.hEvent = event
        buffer = ctypes.create_string_buffer(REPORT_SIZE)
        transferred = wintypes.DWORD()
        if kernel32().ReadFile(handle, buffer, REPORT_SIZE, ctypes.byref(transferred), ctypes.byref(overlapped)):
            return buffer.raw[: transferred.value]
        if ctypes.get_last_error() != ERROR_IO_PENDING:
            raise ctypes.WinError(ctypes.get_last_error())
        if kernel32().WaitForSingleObject(event, int(timeout * 1000)) != 0:
            kernel32().CancelIoEx(handle, ctypes.byref(overlapped))
            return b""
        if not kernel32().GetOverlappedResult(handle, ctypes.byref(overlapped), ctypes.byref(transferred), False):
            raise ctypes.WinError(ctypes.get_last_error())
        return buffer.raw[: transferred.value]
    finally:
        kernel32().CloseHandle(event)


def write_report(handle: int, report: bytes, timeout: float) -> None:
    """Write one output report; HIDClass converts it to SET_REPORT when no OUT pipe exists."""
    event = kernel32().CreateEventW(None, True, False, None)
    try:
        overlapped = Overlapped()
        overlapped.hEvent = event
        transferred = wintypes.DWORD()
        if kernel32().WriteFile(
            handle, report, len(report), ctypes.byref(transferred), ctypes.byref(overlapped)
        ):
            return
        if ctypes.get_last_error() != ERROR_IO_PENDING:
            raise ctypes.WinError(ctypes.get_last_error())
        if kernel32().WaitForSingleObject(event, int(timeout * 1000)) != 0:
            raise RuntimeError("output report write timed out")
        if not kernel32().GetOverlappedResult(handle, ctypes.byref(overlapped), ctypes.byref(transferred), False):
            raise ctypes.WinError(ctypes.get_last_error())
    finally:
        kernel32().CloseHandle(event)


def probe(collection: Collection, frame: bytes, timeout: float) -> dict[str, object]:
    """Write one output report and return the first input report that follows."""
    request = frame.ljust(collection.output_bytes, b"\0")
    handle = open_device(collection.path, flags=FILE_FLAG_OVERLAPPED)
    try:
        write_report(handle, request, timeout)
        reply = read_report(handle, timeout)
    finally:
        kernel32().CloseHandle(handle)
    return {
        "instance_id": collection.instance_id,
        "path": collection.path,
        "usage_page": collection.usage_page,
        "usage": collection.usage,
        "input_bytes": collection.input_bytes,
        "output_bytes": collection.output_bytes,
        "request": request.hex(),
        "reply": reply.hex(),
    }


def parse_frame(text: str) -> bytes:
    try:
        frame = bytes.fromhex(text.replace(" ", ""))
    except ValueError:
        raise argparse.ArgumentTypeError(f"not a hexadecimal frame: {text!r}") from None
    if not 1 <= len(frame) <= REPORT_SIZE:
        raise argparse.ArgumentTypeError(f"frame must hold 1..{REPORT_SIZE} bytes")
    return frame


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--path",
        metavar="SUBSTRING",
        help="open the collection whose path contains this text, for example mi_03&col02",
    )
    parser.add_argument(
        "--frame",
        type=parse_frame,
        default=parse_frame("e035bb0100"),
        help="report bytes in hex",
    )
    parser.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT, help="write/read timeout in seconds")
    parser.add_argument("--list", action="store_true", help="only print the present HID collections")
    args = parser.parse_args()
    if not args.list and not args.path:
        parser.error("--path or --list is required")
    return args


def main() -> int:
    args = parse_args()
    try:
        require_windows()
        present = collections()
        if args.list:
            print(json.dumps([vars(collection) for collection in present], indent=2))
            return 0
        matches = [collection for collection in present if args.path.lower() in collection.path.lower()]
        if len(matches) != 1:
            raise RuntimeError(f"{len(matches)} collections match {args.path!r}")
        print(json.dumps(probe(matches[0], args.frame, args.timeout), indent=2))
    except (RuntimeError, OSError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
