#!/usr/bin/env python3
"""Manage the single Go synthetic USB/IP exporter process.

Detach every Windows or Linux ``vhci_hcd`` client before you stop the
exporter. The exporter writes ``synthetic-ram.bin`` and
``synthetic-flash.bin`` when it receives ``SIGINT``.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import signal
import socket
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

LAB = Path(__file__).resolve().parent
ROOT = LAB.parents[2]
BINARY_NAME = "sing-usbip-synthetic"
DEFAULT_RUNS = Path(
    os.environ.get("SYNTHETIC_USBIP_RUNS_DIR", ROOT / "temporary" / "synthetic-usbip-runs")
)
BINARY = DEFAULT_RUNS / "bin" / BINARY_NAME
DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 3241
LOOPBACK_HOSTS = frozenset({"", "0.0.0.0", "::"})
READY_TIMEOUT = 3.0
READY_INTERVAL = 0.05
STOP_TIMEOUT = 6.0


@dataclass(frozen=True)
class LabState:
    """The exporter process and run recorded in ``active-processes.json``."""

    pid: int
    start_ticks: int
    run: Path
    mode: str
    host: str
    port: int

    @classmethod
    def from_file(cls, path: Path) -> LabState:
        document = json.loads(path.read_text())
        server = document["server"]
        return cls(
            pid=int(server["pid"]),
            start_ticks=int(server["start_ticks"]),
            run=Path(document["run"]),
            mode=document["mode"],
            host=str(document.get("host", DEFAULT_HOST)),
            port=int(document.get("port", DEFAULT_PORT)),
        )

    def to_document(self) -> dict[str, object]:
        return {
            "server": {"pid": self.pid, "start_ticks": self.start_ticks},
            "run": str(self.run),
            "mode": self.mode,
            "host": self.host,
            "port": self.port,
        }

    @property
    def is_running(self) -> bool:
        try:
            process_state, ticks = process_stat(self.pid)
        except FileNotFoundError:
            return False
        if process_state == "Z" or ticks != self.start_ticks:
            return False
        return BINARY_NAME.encode() in Path(f"/proc/{self.pid}/cmdline").read_bytes()


def process_stat(pid: int) -> tuple[str, int]:
    """Return the ``/proc`` state character and start time of ``pid``."""
    stat = Path(f"/proc/{pid}/stat").read_text()
    fields = stat.split(") ", 1)[1].split()
    return fields[0], int(fields[19])


def active_state_file(runs_dir: Path) -> Path:
    return runs_dir / "logs" / "active-processes.json"


def stopped_state_file(runs_dir: Path) -> Path:
    return runs_dir / "logs" / "last-stopped-processes.json"


def build_inputs() -> list[Path]:
    """Return every file whose timestamp decides whether the binary is stale."""
    manifests = [path for path in (LAB / "go.mod", LAB / "go.sum") if path.exists()]
    return [*LAB.rglob("*.go"), *manifests]


def needs_build() -> bool:
    if not BINARY.exists():
        return True
    built = BINARY.stat().st_mtime
    return any(source.stat().st_mtime > built for source in build_inputs())


def build_exporter(force: bool = False) -> None:
    if not force and not needs_build():
        return
    BINARY.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["go", "build", "-o", str(BINARY), "."], cwd=LAB, check=True)
    print(f"built {BINARY}", file=sys.stderr)


def resolve_endpoint(listen: str | None, port: int) -> tuple[str, int]:
    """Return the TCP endpoint that accepts connections for readiness probes."""
    if not listen:
        return DEFAULT_HOST, port
    host, separator, port_text = listen.rpartition(":")
    if not separator or not port_text.isdigit():
        raise RuntimeError(f"--listen must be HOST:PORT, got {listen!r}")
    host = host.strip("[]")
    return (DEFAULT_HOST if host in LOOPBACK_HOSTS else host), int(port_text)


def exporter_command(args: argparse.Namespace, run: Path) -> list[str]:
    command = [str(BINARY), "--mode", args.mode, "--out", str(run), "--port", str(args.port)]
    optional = (
        ("--listen", args.listen),
        ("--busid", args.busid),
        ("--preset", args.preset),
        ("--family", args.family),
        ("--vid", args.vid),
        ("--pid", args.pid),
        ("--alignment", args.alignment),
        ("--jedec-id", args.jedec_id),
        ("--transfer-limit", args.transfer_limit),
        ("--device-config", args.device_config),
    )
    for flag, value in optional:
        if value is not None:
            command += [flag, str(value)]
    return command


def wait_for_listener(process: subprocess.Popen, host: str, port: int) -> None:
    """Wait until the exporter accepts TCP connections or exits."""
    deadline = time.monotonic() + READY_TIMEOUT
    while True:
        if process.poll() is not None:
            raise RuntimeError(f"Exporter exited with status {process.returncode} before listening")
        try:
            with socket.create_connection((host, port), timeout=READY_INTERVAL):
                return
        except OSError:
            pass
        if time.monotonic() >= deadline:
            raise RuntimeError(
                f"Exporter did not listen on {host}:{port} within {READY_TIMEOUT:.1f}s"
            )
        time.sleep(READY_INTERVAL)


def wait_for_exit(pid: int, timeout: float = STOP_TIMEOUT) -> None:
    deadline = time.monotonic() + timeout
    while True:
        try:
            process_state, _ = process_stat(pid)
        except FileNotFoundError:
            return
        if process_state == "Z":
            return
        if time.monotonic() >= deadline:
            raise RuntimeError(f"Exporter pid {pid} ignored SIGINT")
        time.sleep(0.1)


def abort(process: subprocess.Popen) -> None:
    """Stop an exporter that never became ready without leaking the process."""
    if process.poll() is not None:
        return
    with contextlib.suppress(ProcessLookupError):
        os.kill(process.pid, signal.SIGINT)
    try:
        process.wait(timeout=STOP_TIMEOUT)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait(timeout=STOP_TIMEOUT)


def start(args: argparse.Namespace) -> None:
    active = active_state_file(args.runs_dir)
    if active.exists():
        raise RuntimeError(f"Lab state already exists at {active}; run 'stop' first")
    run = args.runs_dir / args.name
    if run.exists():
        raise RuntimeError(f"Run directory already exists: {run}")
    build_exporter()
    logs = active.parent
    logs.mkdir(parents=True, exist_ok=True)
    run.mkdir(parents=True)
    host, port = resolve_endpoint(args.listen, args.port)
    log_path = logs / f"{args.name}-server.log"
    with log_path.open("w") as log_file:
        process = subprocess.Popen(
            exporter_command(args, run),
            stdout=log_file,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
    state = LabState(
        pid=process.pid,
        start_ticks=process_stat(process.pid)[1],
        run=run,
        mode=args.mode,
        host=host,
        port=port,
    )
    try:
        wait_for_listener(process, host, port)
    except RuntimeError as error:
        abort(process)
        raise RuntimeError(f"{error}; see {log_path}") from error
    active.write_text(json.dumps(state.to_document(), indent=2) + "\n")
    print(json.dumps(state.to_document()))


def stop(runs_dir: Path) -> None:
    active = active_state_file(runs_dir)
    if not active.exists():
        raise RuntimeError(f"No active lab state at {active}")
    state = LabState.from_file(active)
    try:
        process_state, ticks = process_stat(state.pid)
    except FileNotFoundError:
        process_state = None
    if process_state is not None and process_state != "Z":
        if ticks != state.start_ticks:
            raise RuntimeError(f"PID {state.pid} was reused; refusing to signal it")
        if BINARY_NAME.encode() not in Path(f"/proc/{state.pid}/cmdline").read_bytes():
            raise RuntimeError(f"PID {state.pid} is not the synthetic exporter")
        os.kill(state.pid, signal.SIGINT)
        wait_for_exit(state.pid)
    active.replace(stopped_state_file(runs_dir))
    print(json.dumps(state.to_document()))


def listening(host: str, port: int) -> bool:
    try:
        with socket.create_connection((host, port), timeout=READY_INTERVAL):
            return True
    except OSError:
        return False


def status(runs_dir: Path) -> None:
    active = active_state_file(runs_dir)
    if not active.exists():
        print(json.dumps({"running": False, "state": str(active)}))
        return
    state = LabState.from_file(active)
    document = {"running": state.is_running, "listening": listening(state.host, state.port)}
    print(json.dumps(document | state.to_document()))


def parse_args() -> tuple[argparse.ArgumentParser, argparse.Namespace]:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("start", "stop", "status", "build"))
    parser.add_argument("--name", help="run directory name; required for start")
    parser.add_argument("--mode", choices=("app", "uboot"), default="uboot")
    parser.add_argument("--runs-dir", type=Path, default=DEFAULT_RUNS)
    parser.add_argument("--port", type=int, default=DEFAULT_PORT, help="exporter TCP port")
    parser.add_argument(
        "--listen",
        metavar="HOST:PORT",
        help="exporter listen address; overrides --port",
    )
    parser.add_argument("--busid", help="exported USB/IP bus ID; defaults to FAKEG3-<mode>")
    parser.add_argument("--preset", choices=("default", "headset", "dongle"))
    parser.add_argument("--family", help="Jieli family CPU tag, for example br28")
    parser.add_argument("--vid", help="device-config VID candidate, for example 35BB")
    parser.add_argument("--pid", help="device-config PID candidate, for example A21F")
    parser.add_argument("--alignment", type=int, help="device-config flash alignment row in bytes")
    parser.add_argument("--jedec-id", help="simulated NOR JEDEC ID, for example 0xef4016")
    parser.add_argument("--transfer-limit", type=int, help="simulated FC 14 transfer limit in bytes")
    parser.add_argument("--device-config", type=Path, help="exporter-side device response JSON")
    parser.add_argument(
        "--force",
        action="store_true",
        help="rebuild the exporter even when the binary is newer than its sources",
    )
    args = parser.parse_args()
    if args.action != "start":
        return parser, args
    if not args.name:
        parser.error("start requires --name")
    if args.name == "logs" or not args.name.replace("-", "").isalnum():
        parser.error(
            "run name must contain only letters, digits, and hyphens, and must not be 'logs'"
        )
    if not 1 <= args.port <= 65535:
        parser.error("--port must be inside 1..65535")
    return parser, args


def main() -> int:
    _, args = parse_args()
    try:
        match args.action:
            case "start":
                start(args)
            case "stop":
                stop(args.runs_dir)
            case "status":
                status(args.runs_dir)
            case "build":
                build_exporter(force=args.force)
    except (RuntimeError, subprocess.CalledProcessError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
