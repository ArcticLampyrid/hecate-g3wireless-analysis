#!/usr/bin/env python3
"""Spawn a Windows PE application under a process-local fake-HID shim and isolation guards.

Installs kernel-device, IOCTL, socket, registry, and upgrade-DLL guards before
resuming the process, logs all synthetic HID traffic and probe events to JSONL,
and kills the spawned process on exit.

Supports both:
- Generic scenes via `--config <scene.json>` or CLI flags (`--vid`, `--pid`, `--passive`, `--probe`, `--gate`)
- The built-in `hecate-g3` reference preset (`--preset hecate-g3`, default when no custom scene is passed)
"""
import argparse
import hashlib
import json
from pathlib import Path
import sys
import time

HECATE_G3_PRESET = {
    'name': 'hecate-g3',
    'expected_sha256': 'f6f3189e1a99ad3fe5e8334b2ba8943679b3b4ea7e224822b73bd43a66c7f92d',
    'require_lab_path_token': 'hecate-controller-lab',
    'agent_config': {},  # Uses DEFAULT_CONFIG in controller_fake_hid.js
    'sweep': [
        (7, [0, 1]),
        (13, [0, 1, 2]),
        (8, [10]),
        (11, [7]),
        (10, [0, 1, 2, 3]),
        (28, [0]),
        (14, [2]),
        (12, [0]),
        (6, [0]),
    ],
}


def parse_probe_spec(spec: str) -> dict:
    """Parse `module!rva[:max_hits]`, e.g. `jl_firmware_upgrade_x64.dll!0x8f21:1`."""
    if '!' not in spec:
        raise ValueError(f'Probe spec must be module!rva[:max_hits], got {spec!r}')
    module, rest = spec.split('!', 1)
    if ':' in rest:
        rva_text, hits_text = rest.split(':', 1)
        max_hits = int(hits_text, 0)
    else:
        rva_text, max_hits = rest, 1
    return {'module': module, 'rva': int(rva_text, 0), 'maxHits': max_hits}


def parse_gate_spec(spec: str) -> dict:
    """Parse `module!pattern@offset:expected->patched`, e.g. `HECATE.exe!39 88 80 00 00 00 7d@6:0x7d->0x7f`."""
    if '!' not in spec or '@' not in spec or ':' not in spec or '->' not in spec:
        raise ValueError(f'Gate spec must be module!pattern@offset:expected->patched, got {spec!r}')
    module, rest = spec.split('!', 1)
    pattern, tail = rest.split('@', 1)
    offset_text, bytes_text = tail.split(':', 1)
    exp_text, patch_text = bytes_text.split('->', 1)
    return {
        'module': module,
        'pattern': pattern.strip(),
        'patchOffset': int(offset_text, 0),
        'expectedByte': int(exp_text, 0),
        'patchedByte': int(patch_text, 0),
    }


def build_scene(args: argparse.Namespace) -> dict:
    if args.config is not None:
        scene = json.loads(args.config.read_text(encoding='utf-8'))
    elif args.vid is not None or args.pid is not None:
        vid = args.vid if args.vid is not None else 0x1234
        pid = args.pid if args.pid is not None else 0x5678
        iface = args.interface if args.interface is not None else 0
        default_path = (
            f'\\\\?\\hid#vid_{vid:04x}&pid_{pid:04x}&mi_{iface:02x}#FAKE_LAB#'
            '{00000000-0000-0000-0000-000000000000}'
        )
        scene = {
            'name': 'cli-custom',
            'expected_sha256': None,
            'require_lab_path_token': None,
            'agent_config': {
                'hid': {
                    'path': args.path or default_path,
                    'vid': vid,
                    'pid': pid,
                    'product': args.product or 'FAKE HID DEVICE',
                    'manufacturer': args.manufacturer or 'FAKE HID LAB',
                    'serial': args.serial or 'FAKE_ONLY_NOT_HARDWARE',
                    'usagePage': args.usage_page,
                    'usage': args.usage,
                    'interfaceNumber': iface,
                },
                'driver': None,
            },
            'sweep': [],
        }
    else:
        scene = dict(HECATE_G3_PRESET)

    if args.sha256 is not None:
        scene['expected_sha256'] = None if args.sha256.lower() == 'any' else args.sha256.lower()
    if args.passive:
        scene['sweep'] = []
    return scene


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--app', type=Path, required=True, help='Path to target Windows PE executable')
    parser.add_argument('--output', type=Path, required=True, help='Output JSONL transcript path')
    parser.add_argument('--wait', type=float, default=20, help='Wait/capture window in seconds (1..300)')
    parser.add_argument('--preset', choices=['hecate-g3'], default='hecate-g3', help='Built-in target preset')
    parser.add_argument('--config', type=Path, help='JSON scene profile overriding preset settings')
    parser.add_argument('--sha256', help='Expected binary SHA-256 hex digest, or "any" to skip verification')
    parser.add_argument('--passive', action='store_true', help='Observe UI / startup traffic without calling internal setters')
    parser.add_argument('--vid', type=lambda x: int(x, 0), help='Synthetic USB Vendor ID (e.g. 0x35bb)')
    parser.add_argument('--pid', type=lambda x: int(x, 0), help='Synthetic USB Product ID (e.g. 0xa21f)')
    parser.add_argument('--product', help='Synthetic USB product string')
    parser.add_argument('--manufacturer', help='Synthetic USB manufacturer string')
    parser.add_argument('--serial', help='Synthetic USB serial string')
    parser.add_argument('--path', help='Synthetic hid_enumerate device path')
    parser.add_argument('--usage-page', type=lambda x: int(x, 0), default=0xFF02, help='Synthetic HID usage page')
    parser.add_argument('--usage', type=lambda x: int(x, 0), default=0x0002, help='Synthetic HID usage')
    parser.add_argument('--interface', type=int, default=3, help='Synthetic USB interface number')
    parser.add_argument('--probe', action='append', default=[], help='One-shot probe: module!rva[:max_hits]')
    parser.add_argument('--gate', action='append', default=[], help='In-memory signature gate: module!pattern@offset:expected->patched')
    args = parser.parse_args()

    if sys.platform != 'win32':
        parser.error('Windows process-local capture only')
    if not 1 <= args.wait <= 300:
        parser.error('--wait must be 1..300 seconds')

    scene = build_scene(args)
    probes = [parse_probe_spec(p) for p in args.probe] + scene.get('probes', [])
    gates = [parse_gate_spec(g) for g in args.gate] + scene.get('gates', [])

    app = args.app.resolve()
    path_token = scene.get('require_lab_path_token')
    if path_token and path_token.lower() not in app.as_posix().lower():
        parser.error(f'Target path must reside inside an isolated lab directory containing {path_token!r}')

    digest = hashlib.sha256(app.read_bytes()).hexdigest()
    expected_sha = scene.get('expected_sha256')
    if expected_sha and digest != expected_sha.lower():
        parser.error(f'Binary SHA-256 mismatch: got {digest}, expected {expected_sha}')

    import frida

    agent_path = Path(__file__).with_name('controller_fake_hid.js')
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open('w', encoding='utf-8') as log:
        def record(event):
            log.write(json.dumps(event, ensure_ascii=False) + '\n')
            log.flush()

        def on_message(msg, _data):
            record({'source': 'agent', **msg})

        record({
            'event': 'provenance',
            'scene': scene.get('name', 'custom'),
            'app': str(app),
            'sha256': digest,
            'frida': frida.__version__,
            'scope': 'real controller, synthetic replies, no real HID forwarding',
            'agent_sha256': hashlib.sha256(agent_path.read_bytes()).hexdigest(),
            'runner_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        })

        device = frida.get_local_device()
        pid = None
        try:
            pid = device.spawn([str(app)], cwd=str(app.parent))
            record({'event': 'spawn', 'pid': pid})
            session = device.attach(pid)
            script = session.create_script(agent_path.read_text(encoding='utf-8'))
            script.on('message', on_message)
            script.load()

            if scene.get('agent_config'):
                script.exports_sync.configure(scene['agent_config'])
            for gate in gates:
                record({'event': 'gate_result', 'applied': script.exports_sync.patch_signature(gate)})
            for probe in probes:
                record({'event': 'probe_result', **script.exports_sync.install_probe(probe)})

            state = script.exports_sync.state()
            record({'event': 'pre_resume_guards', 'state': state})
            required_guards = scene.get('required_guards', ['hid', 'fileGuard', 'ioctlGuard', 'network'])
            if not all(state['audit'].get(k) for k in required_guards):
                raise RuntimeError('Isolation guards missing; target NOT resumed')

            device.resume(pid)
            sweep = scene.get('sweep') or []
            if sweep:
                deadline = time.monotonic() + args.wait
                while time.monotonic() < deadline:
                    time.sleep(0.2)
                    state = script.exports_sync.state()
                    if state['contexts']:
                        break
                record({'event': 'connected_state', 'state': state})
                if not state['contexts']:
                    raise RuntimeError('No controller context captured for fake HID')
                for property_id, values in sweep:
                    for value in values:
                        record({'event': 'invoke_result', **script.exports_sync.invoke(property_id, value)})
                        time.sleep(0.1)
            else:
                time.sleep(args.wait)

            record({'event': 'complete', 'state': script.exports_sync.state()})
        except Exception as exc:
            record({'event': 'failure', 'error': repr(exc)})
            raise
        finally:
            if pid is not None:
                try:
                    device.kill(pid)
                    record({'event': 'killed_lab_process', 'pid': pid})
                except Exception as exc:
                    record({'event': 'kill_result', 'error': repr(exc)})


if __name__ == '__main__':
    main()
