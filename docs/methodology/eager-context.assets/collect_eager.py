#!/usr/bin/env python3
"""Collect eager document context through Hyalo and render it as XML."""
import argparse
import json
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import xml.etree.ElementTree as ET


def find_hyalo():
    executable = shutil.which('hyalo')
    if executable:
        return executable
    cargo_binary = Path.home() / '.cargo' / 'bin' / (
        'hyalo.exe' if sys.platform == 'win32' else 'hyalo'
    )
    if cargo_binary.is_file():
        return str(cargo_binary)
    raise ValueError('Hyalo is required. Install via system package manager or `cargo install hyalo-cli`')


def hyalo_json(root, hyalo, arguments):
    command = [
        hyalo, '--dir', str(root / 'docs'), *arguments,
        '--format', 'json', '--no-hints',
    ]
    result = subprocess.run(
        command, cwd=root, capture_output=True, text=True, encoding='utf-8',
        check=False,
    )
    if result.returncode:
        diagnostic = '\n'.join(
            part for part in (result.stderr.strip(), result.stdout.strip()) if part
        )
        raise ValueError(f'Hyalo failed ({result.returncode}): {diagnostic}')
    payload = json.loads(result.stdout)
    if not isinstance(payload, dict):
        raise ValueError('Hyalo returned an unexpected JSON envelope')
    return payload


def discover(root, hyalo, portable_only=False):
    # Invalid YAML could hide an eager field from find; let Hyalo detect it.
    hyalo_json(root, hyalo, ['lint', '--rule', 'HYALO005', '--strict'])
    arguments = [
        'find', '--property', 'eager', '--limit', '0',
        '--fields', 'file,properties', '--sort', 'file',
    ]
    if portable_only:
        arguments += ['--property', 'local=false']
    payload = hyalo_json(root, hyalo, arguments)
    records = payload.get('results')
    if not isinstance(records, list) or payload.get('total') != len(records):
        raise ValueError('Hyalo returned an incomplete or unexpected document list')
    return records


def read_body(root, hyalo, name):
    payload = hyalo_json(root, hyalo, ['read', '--file', name])
    results = payload.get('results')
    if not isinstance(results, dict) or not isinstance(results.get('content'), str):
        raise ValueError(f'Hyalo returned an unexpected read payload for {name}')
    return results['content'].lstrip('\r\n')


def render(root, hyalo, records, portable_only=False):
    """Build the entire result before emitting anything, including on failure."""
    vault = (root / 'docs').resolve()
    documents = ET.Element('eager-context')
    seen = set()
    for record in sorted(records, key=lambda item: item['file']):
        name = record['file']
        relative = PurePosixPath(name)
        path = (vault / name).resolve()
        if (relative.is_absolute() or '..' in relative.parts or '\\' in name
                or not path.is_relative_to(vault) or relative.suffix != '.md'):
            raise ValueError(f'Invalid vault document path: {name}')
        if name in seen:
            raise ValueError(f'Duplicate document: {name}')
        seen.add(name)
        if not path.is_file():
            raise ValueError(f'Document is missing: {name}')
        properties = record['properties']
        mode = properties.get('eager', 'off')
        if mode not in ('off', 'short', 'full'):
            raise ValueError(f'{name}: eager must be off, short, or full')
        for field in ('title', 'description'):
            if not isinstance(properties.get(field), str) or not properties[field].strip():
                raise ValueError(f'{name}: missing or invalid {field}')
        local = properties.get('local')
        if not isinstance(local, bool):
            raise ValueError(f'{name}: local must be a boolean')
        if portable_only and local:
            raise ValueError(f'Hyalo included a local document in portable-only mode: {name}')
        if mode == 'off':
            continue
        document = ET.SubElement(documents, 'document', {
            'path': 'docs/' + relative.as_posix(),
            'title': properties['title'],
            'local': str(local).lower(),
            'eager': mode,
        })
        ET.SubElement(document, 'description').text = properties['description']
        if mode == 'full':
            ET.SubElement(document, 'content', {'format': 'markdown'}).text = (
                read_body(root, hyalo, name)
            )
    ET.indent(documents, space='  ')
    output = ET.tostring(documents, encoding='unicode') + '\n'
    # ElementTree escapes markup but does not reject illegal XML control chars.
    ET.fromstring(output)
    return output


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        '--root', type=Path, default=Path(__file__).resolve().parents[3],
        help='Repository root (default: inferred from this script)',
    )
    parser.add_argument('--hyalo', help='Hyalo executable (default: PATH or Cargo bin)')
    parser.add_argument(
        '--portable-only', action='store_true', help='Exclude documents with local: true',
    )
    args = parser.parse_args(argv)
    try:
        root = args.root.resolve()
        if not (root / 'docs').is_dir():
            raise ValueError(f'Documentation vault is missing: {root / "docs"}')
        hyalo = args.hyalo or find_hyalo()
        records = discover(root, hyalo, args.portable_only)
        output = render(root, hyalo, records, args.portable_only)
    except (OSError, ValueError, KeyError, TypeError, ET.ParseError) as error:
        print(f'collect_eager: {error}', file=sys.stderr)
        return 1
    sys.stdout.write(output)
    return 0


if __name__ == '__main__':
    sys.exit(main())
