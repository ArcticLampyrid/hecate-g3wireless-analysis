#!/usr/bin/env python3
"""Scan PE (or ELF/Mach-O/raw binary) files for embedded google.protobuf.FileDescriptorProto schemas.

Extracts all serialized FileDescriptorProto wire blobs from .rdata (or any section),
validates their protobuf wire structure without requiring external protobuf packages,
and exports:
  - Raw binary descriptors (protos/<path>.desc) and a combined FileDescriptorSet (descriptor_set.pb)
  - Decoded JSON schemas (protos/<path>.json, compatible with google.protobuf.json_format.MessageToDict)
  - Reconstructed human-readable .proto IDL files (protos/<path>.proto)
  - A provenance.json manifest indexing offsets, virtual addresses, SHA-256 digests, and counts
"""
import argparse
from dataclasses import dataclass
import fnmatch
import hashlib
import json
from pathlib import Path
import re
import struct
import sys
from typing import Any, Optional

FIELD_TYPES: dict[int, tuple[str, str]] = {
    1: ('TYPE_DOUBLE', 'double'),
    2: ('TYPE_FLOAT', 'float'),
    3: ('TYPE_INT64', 'int64'),
    4: ('TYPE_UINT64', 'uint64'),
    5: ('TYPE_INT32', 'int32'),
    6: ('TYPE_FIXED64', 'fixed64'),
    7: ('TYPE_FIXED32', 'fixed32'),
    8: ('TYPE_BOOL', 'bool'),
    9: ('TYPE_STRING', 'string'),
    10: ('TYPE_GROUP', 'group'),
    11: ('TYPE_MESSAGE', 'message'),
    12: ('TYPE_BYTES', 'bytes'),
    13: ('TYPE_UINT32', 'uint32'),
    14: ('TYPE_ENUM', 'enum'),
    15: ('TYPE_SFIXED32', 'sfixed32'),
    16: ('TYPE_SFIXED64', 'sfixed64'),
    17: ('TYPE_SINT32', 'sint32'),
    18: ('TYPE_SINT64', 'sint64'),
}

TYPE_ENUM_TO_PROTO = {enum_name: proto_kw for enum_name, proto_kw in FIELD_TYPES.values()}

FIELD_LABELS: dict[int, tuple[str, str]] = {
    1: ('LABEL_OPTIONAL', 'optional'),
    2: ('LABEL_REQUIRED', 'required'),
    3: ('LABEL_REPEATED', 'repeated'),
}

# Allowed top-level FileDescriptorProto wire tags
FILE_DESC_LEN_FIELDS = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 999}
FILE_DESC_VARINT_FIELDS = {10, 11, 14}
FILE_DESC_SINGULAR_FIELDS = {1, 2, 8, 9, 12, 14}
IDENT_RE = re.compile(r'^[A-Za-z_][A-Za-z0-9_]*$')
PACKAGE_RE = re.compile(r'^[A-Za-z_][A-Za-z0-9_.]*$')
PROTO_NAME_RE = re.compile(rb'\x0a([\x07-\x7f])([A-Za-z0-9_./\-]{6,127}\.proto)')


@dataclass(frozen=True)
class ExtractedDescriptor:
    name: str
    package: str
    syntax: str
    file_offset: int
    va: Optional[int]
    section: Optional[str]
    raw: bytes
    schema: dict[str, Any]
    proto_source: str

    @property
    def sha256(self) -> str:
        return hashlib.sha256(self.raw).hexdigest()

    @property
    def message_count(self) -> int:
        return len(self.schema.get('message_type', ()))

    @property
    def enum_count(self) -> int:
        return len(self.schema.get('enum_type', ()))

    @property
    def service_count(self) -> int:
        return len(self.schema.get('service', ()))

    @property
    def rpc_count(self) -> int:
        return sum(len(svc.get('method', ())) for svc in self.schema.get('service', ()))


def _read_varint(buf: bytes, pos: int, limit: int) -> tuple[Optional[int], int]:
    val = 0
    shift = 0
    while pos < limit:
        b = buf[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if not (b & 0x80):
            return val, pos
        shift += 7
        if shift >= 64:
            return None, pos
    return None, pos


def _encode_varint(val: int) -> bytes:
    out = bytearray()
    while val >= 0x80:
        out.append((val & 0x7F) | 0x80)
        val >>= 7
    out.append(val)
    return bytes(out)


def _parse_pe_sections(data: bytes) -> Optional[tuple[int, list[tuple[str, int, int, int]]]]:
    """Return (image_base, [(sec_name, rva, raw_offset, raw_size), ...]) if data is a PE image."""
    if len(data) < 0x40 or data[:2] != b'MZ':
        return None
    pe = struct.unpack_from('<I', data, 0x3C)[0]
    if pe + 24 > len(data) or data[pe:pe + 4] != b'PE\0\0':
        return None
    num_sections, opt_size = struct.unpack_from('<HH', data, pe + 6)[0], struct.unpack_from('<H', data, pe + 20)[0]
    opt = pe + 24
    magic = struct.unpack_from('<H', data, opt)[0]
    image_base = struct.unpack_from('<Q' if magic == 0x20B else '<I', data, opt + (24 if magic == 0x20B else 28))[0]
    sec_start = opt + opt_size
    sections = []
    for i in range(num_sections):
        off = sec_start + i * 40
        if off + 40 > len(data):
            break
        raw_name, _, rva, rsize, roff = struct.unpack_from('<8sIIII', data, off)
        sections.append((raw_name.rstrip(b'\0').decode('ascii', 'replace'), rva, roff, rsize))
    return image_base, sections


def _pe_location(pe_info: Optional[tuple[int, list[tuple[str, int, int, int]]]], file_offset: int) -> tuple[Optional[int], Optional[str]]:
    if pe_info is None:
        return None, None
    image_base, sections = pe_info
    for name, rva, roff, rsize in sections:
        if roff <= file_offset < roff + rsize:
            return image_base + rva + (file_offset - roff), name
    return None, None


def _to_int32(val: int) -> int:
    if val >= (1 << 63):
        val -= (1 << 64)
    if val >= (1 << 31):
        val -= (1 << 32)
    return val


def _iter_wire(buf: bytes):
    pos = 0
    limit = len(buf)
    while pos < limit:
        tag, pos = _read_varint(buf, pos, limit)
        if tag is None or tag == 0:
            raise ValueError('Invalid protobuf wire tag')
        field_num = tag >> 3
        wire_type = tag & 0x7
        if wire_type == 0:
            val, pos = _read_varint(buf, pos, limit)
            if val is None:
                raise ValueError('Truncated varint')
            yield field_num, wire_type, val
        elif wire_type == 1:
            if pos + 8 > limit:
                raise ValueError('Truncated fixed64')
            yield field_num, wire_type, buf[pos:pos + 8]
            pos += 8
        elif wire_type == 2:
            length, pos = _read_varint(buf, pos, limit)
            if length is None or pos + length > limit:
                raise ValueError('Truncated length-delimited field')
            yield field_num, wire_type, buf[pos:pos + length]
            pos += length
        elif wire_type == 5:
            if pos + 4 > limit:
                raise ValueError('Truncated fixed32')
            yield field_num, wire_type, buf[pos:pos + 4]
            pos += 4
        else:
            raise ValueError(f'Unsupported protobuf wire type {wire_type}')


def _parse_enum_value(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 1 and w == 2:
            out['name'] = v.decode('utf-8')
        elif f == 2 and w == 0:
            out['number'] = _to_int32(v)
    if 'name' not in out or not IDENT_RE.match(out['name']):
        raise ValueError('Invalid EnumValueDescriptorProto name')
    return out


def _parse_enum(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 1 and w == 2:
            out['name'] = v.decode('utf-8')
        elif f == 2 and w == 2:
            out.setdefault('value', []).append(_parse_enum_value(v))
    if 'name' not in out or not IDENT_RE.match(out['name']):
        raise ValueError('Invalid EnumDescriptorProto name')
    return out


def _parse_field_options(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 2 and w == 0:
            out['packed'] = bool(v)
        elif f == 3 and w == 0:
            out['deprecated'] = bool(v)
    return out


def _parse_field(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 1 and w == 2:
            out['name'] = v.decode('utf-8')
        elif f == 2 and w == 2:
            out['extendee'] = v.decode('utf-8')
        elif f == 3 and w == 0:
            out['number'] = _to_int32(v)
        elif f == 4 and w == 0:
            if v not in FIELD_LABELS:
                raise ValueError(f'Unknown field label {v}')
            out['label'] = FIELD_LABELS[v][0]
        elif f == 5 and w == 0:
            if v not in FIELD_TYPES:
                raise ValueError(f'Unknown field type {v}')
            out['type'] = FIELD_TYPES[v][0]
        elif f == 6 and w == 2:
            out['type_name'] = v.decode('utf-8')
        elif f == 7 and w == 2:
            out['default_value'] = v.decode('utf-8', 'replace')
        elif f == 8 and w == 2:
            opts = _parse_field_options(v)
            if opts:
                out['options'] = opts
        elif f == 9 and w == 0:
            out['oneof_index'] = _to_int32(v)
        elif f == 10 and w == 2:
            out['json_name'] = v.decode('utf-8')
        elif f == 17 and w == 0:
            out['proto3_optional'] = bool(v)
    if 'name' not in out or not IDENT_RE.match(out['name']):
        raise ValueError('Invalid FieldDescriptorProto name')
    return out


def _parse_oneof(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 1 and w == 2:
            out['name'] = v.decode('utf-8')
    if 'name' not in out or not IDENT_RE.match(out['name']):
        raise ValueError('Invalid OneofDescriptorProto name')
    return out


def _parse_message_options(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 1 and w == 0:
            out['message_set_wire_format'] = bool(v)
        elif f == 2 and w == 0:
            out['no_standard_descriptor_accessor'] = bool(v)
        elif f == 3 and w == 0:
            out['deprecated'] = bool(v)
        elif f == 7 and w == 0:
            out['map_entry'] = bool(v)
    return out


def _parse_message(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 1 and w == 2:
            out['name'] = v.decode('utf-8')
        elif f == 2 and w == 2:
            out.setdefault('field', []).append(_parse_field(v))
        elif f == 3 and w == 2:
            out.setdefault('nested_type', []).append(_parse_message(v))
        elif f == 4 and w == 2:
            out.setdefault('enum_type', []).append(_parse_enum(v))
        elif f == 6 and w == 2:
            out.setdefault('extension', []).append(_parse_field(v))
        elif f == 7 and w == 2:
            opts = _parse_message_options(v)
            if opts:
                out['options'] = opts
        elif f == 8 and w == 2:
            out.setdefault('oneof_decl', []).append(_parse_oneof(v))
        elif f == 10 and w == 2:
            out.setdefault('reserved_name', []).append(v.decode('utf-8'))
    if 'name' not in out or not IDENT_RE.match(out['name']):
        raise ValueError('Invalid DescriptorProto name')
    return out


def _parse_method(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 1 and w == 2:
            out['name'] = v.decode('utf-8')
        elif f == 2 and w == 2:
            out['input_type'] = v.decode('utf-8')
        elif f == 3 and w == 2:
            out['output_type'] = v.decode('utf-8')
        elif f == 5 and w == 0:
            out['client_streaming'] = bool(v)
        elif f == 6 and w == 0:
            out['server_streaming'] = bool(v)
    if 'name' not in out or not IDENT_RE.match(out['name']):
        raise ValueError('Invalid MethodDescriptorProto name')
    return out


def _parse_service(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for f, w, v in _iter_wire(buf):
        if f == 1 and w == 2:
            out['name'] = v.decode('utf-8')
        elif f == 2 and w == 2:
            out.setdefault('method', []).append(_parse_method(v))
    if 'name' not in out or not IDENT_RE.match(out['name']):
        raise ValueError('Invalid ServiceDescriptorProto name')
    return out


def _parse_file_options(buf: bytes) -> dict[str, Any]:
    out: dict[str, Any] = {}
    string_opts = {
        1: 'java_package',
        8: 'java_outer_classname',
        11: 'go_package',
        36: 'objc_class_prefix',
        37: 'csharp_namespace',
        39: 'swift_prefix',
        40: 'php_class_prefix',
        41: 'php_namespace',
        44: 'php_metadata_namespace',
        45: 'ruby_package',
    }
    bool_opts = {
        10: 'java_multiple_files',
        16: 'cc_generic_services',
        17: 'java_generic_services',
        18: 'py_generic_services',
        23: 'deprecated',
        31: 'cc_enable_arenas',
    }
    for f, w, v in _iter_wire(buf):
        if f in string_opts and w == 2:
            out[string_opts[f]] = v.decode('utf-8', 'replace')
        elif f in bool_opts and w == 0:
            out[bool_opts[f]] = bool(v)
    return out


def _scan_and_parse_descriptor(data: bytes, start: int, max_len: int = 524288) -> Optional[tuple[bytes, dict[str, Any]]]:
    limit = min(len(data), start + max_len)
    pos = start
    prev_field = 0
    seen_singular: set[int] = set()
    schema: dict[str, Any] = {}

    while pos < limit:
        if data[pos] == 0:
            break
        tag, next_pos = _read_varint(data, pos, limit)
        if tag is None or tag == 0:
            break
        field_num = tag >> 3
        wire_type = tag & 0x7

        if field_num < prev_field or field_num in seen_singular:
            break

        try:
            if wire_type == 2 and field_num in FILE_DESC_LEN_FIELDS:
                length, payload_pos = _read_varint(data, next_pos, limit)
                if length is None or payload_pos + length > limit:
                    break
                payload = data[payload_pos:payload_pos + length]
                if field_num == 1:
                    name = payload.decode('ascii')
                    if not name.endswith('.proto'):
                        break
                    schema['name'] = name
                elif field_num == 2:
                    pkg = payload.decode('ascii')
                    if pkg and not PACKAGE_RE.match(pkg):
                        break
                    schema['package'] = pkg
                elif field_num == 3:
                    dep = payload.decode('ascii')
                    if not dep.endswith('.proto'):
                        break
                    schema.setdefault('dependency', []).append(dep)
                elif field_num == 4:
                    schema.setdefault('message_type', []).append(_parse_message(payload))
                elif field_num == 5:
                    schema.setdefault('enum_type', []).append(_parse_enum(payload))
                elif field_num == 6:
                    schema.setdefault('service', []).append(_parse_service(payload))
                elif field_num == 7:
                    schema.setdefault('extension', []).append(_parse_field(payload))
                elif field_num == 8:
                    opts = _parse_file_options(payload)
                    if opts:
                        schema['options'] = opts
                elif field_num == 9:
                    for sf, sw, _ in _iter_wire(payload):
                        if sf != 1 or sw != 2:
                            raise ValueError('Invalid SourceCodeInfo')
                elif field_num in (10, 11):
                    key = 'public_dependency' if field_num == 10 else 'weak_dependency'
                    ppos = 0
                    while ppos < len(payload):
                        v, ppos = _read_varint(payload, ppos, len(payload))
                        if v is None:
                            raise ValueError('Invalid packed dependency')
                        schema.setdefault(key, []).append(_to_int32(v))
                elif field_num == 12:
                    syntax = payload.decode('ascii')
                    if syntax not in ('proto2', 'proto3', 'editions'):
                        break
                    schema['syntax'] = syntax
                pos = payload_pos + length
            elif wire_type == 0 and field_num in FILE_DESC_VARINT_FIELDS:
                val, val_pos = _read_varint(data, next_pos, limit)
                if val is None:
                    break
                if field_num == 10:
                    schema.setdefault('public_dependency', []).append(_to_int32(val))
                elif field_num == 11:
                    schema.setdefault('weak_dependency', []).append(_to_int32(val))
                elif field_num == 14:
                    schema['edition'] = _to_int32(val)
                pos = val_pos
            else:
                break
        except (UnicodeDecodeError, ValueError):
            break

        if field_num in FILE_DESC_SINGULAR_FIELDS:
            seen_singular.add(field_num)
        prev_field = field_num

    if 'name' not in schema or pos <= start:
        return None
    if len(schema) < 2:
        return None
    return data[start:pos], schema


def _format_type_name(type_name: str, current_pkg: str) -> str:
    clean = type_name.lstrip('.')
    if current_pkg and clean.startswith(current_pkg + '.'):
        rel = clean[len(current_pkg) + 1:]
        if rel:
            return rel
    return clean


def _render_enum(enum_def: dict[str, Any], indent: str = '') -> list[str]:
    lines = [f"{indent}enum {enum_def['name']} {{"]
    for val in enum_def.get('value', ()):
        lines.append(f"{indent}  {val['name']} = {val.get('number', 0)};")
    lines.append(f'{indent}}}')
    return lines


def _render_field_decl(field: dict[str, Any], syntax: str, pkg: str, map_entries: dict[str, tuple[str, str]], in_oneof: bool = False) -> str:
    ftype = TYPE_ENUM_TO_PROTO.get(field.get('type', ''), 'bytes')
    raw_type_name = field.get('type_name', '')
    if ftype in ('message', 'enum') and raw_type_name:
        short_type = raw_type_name.split('.')[-1]
        if short_type in map_entries and field.get('label') == 'LABEL_REPEATED':
            k_type, v_type = map_entries[short_type]
            return f"map<{k_type}, {v_type}> {field['name']} = {field.get('number', 0)};"
        ftype = _format_type_name(raw_type_name, pkg)

    prefix = ''
    if not in_oneof:
        label = field.get('label', 'LABEL_OPTIONAL')
        if label == 'LABEL_REPEATED':
            prefix = 'repeated '
        elif label == 'LABEL_REQUIRED':
            prefix = 'required '
        elif syntax == 'proto2' or field.get('proto3_optional'):
            prefix = 'optional '

    opts = []
    if 'default_value' in field:
        dval = field['default_value']
        if field.get('type') == 'TYPE_STRING':
            opts.append(f'default = "{dval}"')
        else:
            opts.append(f'default = {dval}')
    opt_str = f" [{', '.join(opts)}]" if opts else ''
    return f"{prefix}{ftype} {field['name']} = {field.get('number', 0)}{opt_str};"


def _render_message(msg: dict[str, Any], syntax: str, pkg: str, indent: str = '') -> list[str]:
    lines = [f"{indent}message {msg['name']} {{"]
    inner = indent + '  '

    map_entries: dict[str, tuple[str, str]] = {}
    normal_nested = []
    for nested in msg.get('nested_type', ()):
        if nested.get('options', {}).get('map_entry'):
            fields = {f.get('number'): f for f in nested.get('field', ())}
            kf, vf = fields.get(1, {}), fields.get(2, {})
            kt = TYPE_ENUM_TO_PROTO.get(kf.get('type', ''), 'string')
            vt = TYPE_ENUM_TO_PROTO.get(vf.get('type', ''), 'bytes')
            if vt in ('message', 'enum') and vf.get('type_name'):
                vt = _format_type_name(vf['type_name'], pkg)
            map_entries[nested['name']] = (kt, vt)
        else:
            normal_nested.append(nested)

    for enum_def in msg.get('enum_type', ()):
        lines.extend(_render_enum(enum_def, inner))
    for nested in normal_nested:
        lines.extend(_render_message(nested, syntax, pkg, inner))

    oneof_decls = msg.get('oneof_decl', ())
    oneof_groups: dict[int, list[dict[str, Any]]] = {}
    regular_fields = []
    for f in msg.get('field', ()):
        if 'oneof_index' in f and not f.get('proto3_optional'):
            oneof_groups.setdefault(f['oneof_index'], []).append(f)
        else:
            regular_fields.append(f)

    for f in regular_fields:
        lines.append(inner + _render_field_decl(f, syntax, pkg, map_entries, in_oneof=False))

    for idx, decl in enumerate(oneof_decls):
        group = oneof_groups.get(idx)
        if not group:
            continue
        lines.append(f"{inner}oneof {decl['name']} {{")
        for f in group:
            lines.append(inner + '  ' + _render_field_decl(f, syntax, pkg, map_entries, in_oneof=True))
        lines.append(f'{inner}}}')

    lines.append(f'{indent}}}')
    return lines


def render_proto(schema: dict[str, Any]) -> str:
    syntax = schema.get('syntax', 'proto2')
    pkg = schema.get('package', '')
    lines = [f'syntax = "{syntax}";', '']
    if pkg:
        lines.append(f'package {pkg};')
        lines.append('')
    deps = schema.get('dependency', ())
    if deps:
        for dep in deps:
            lines.append(f'import "{dep}";')
        lines.append('')
    for enum_def in schema.get('enum_type', ()):
        lines.extend(_render_enum(enum_def))
        lines.append('')
    for msg in schema.get('message_type', ()):
        lines.extend(_render_message(msg, syntax, pkg))
        lines.append('')
    for svc in schema.get('service', ()):
        lines.append(f"service {svc['name']} {{")
        for m in svc.get('method', ()):
            c_stream = 'stream ' if m.get('client_streaming') else ''
            s_stream = 'stream ' if m.get('server_streaming') else ''
            in_t = _format_type_name(m.get('input_type', ''), pkg)
            out_t = _format_type_name(m.get('output_type', ''), pkg)
            lines.append(f"  rpc {m['name']} ({c_stream}{in_t}) returns ({s_stream}{out_t});")
        lines.append('}')
        lines.append('')
    return '\n'.join(lines).rstrip() + '\n'


def extract_all(
    binary: bytes,
    name_filter: Optional[str] = None,
    exact_name: Optional[str] = None,
    exclude_well_known: bool = False,
) -> list[ExtractedDescriptor]:
    pe_info = _parse_pe_sections(binary)

    results: list[ExtractedDescriptor] = []
    for match in PROTO_NAME_RE.finditer(binary):
        decl_len = match.group(1)[0]
        raw_name = match.group(2)
        if decl_len != len(raw_name):
            continue
        proto_name = raw_name.decode('ascii')
        if exact_name and proto_name != exact_name:
            continue
        if exclude_well_known and proto_name.startswith('google/protobuf/'):
            continue

        parsed = _scan_and_parse_descriptor(binary, match.start())
        if parsed is None:
            continue
        raw_blob, schema = parsed
        pkg = schema.get('package', '')
        if name_filter:
            pat = name_filter.lower()
            if not (
                fnmatch.fnmatch(proto_name.lower(), pat)
                or fnmatch.fnmatch(pkg.lower(), pat)
                or pat in proto_name.lower()
                or pat in pkg.lower()
            ):
                continue

        va, sec_name = _pe_location(pe_info, match.start())
        results.append(
            ExtractedDescriptor(
                name=proto_name,
                package=pkg,
                syntax=schema.get('syntax', 'proto2'),
                file_offset=match.start(),
                va=va,
                section=sec_name,
                raw=raw_blob,
                schema=schema,
                proto_source=render_proto(schema),
            )
        )
    return results


def extract(binary: bytes, name: str = 'thx_audio_properties.proto') -> tuple[int, bytes, dict[str, Any]]:
    """Extract a single descriptor by name (default: thx_audio_properties.proto)."""
    matches = extract_all(binary, exact_name=name)
    if not matches:
        raise ValueError(f'Embedded descriptor {name!r} not found')
    item = matches[0]
    return item.file_offset, item.raw, item.schema


def _safe_rel_stem(proto_name: str, seen_counts: dict[str, int]) -> Path:
    rel = Path(proto_name)
    parts = [p for p in rel.parts if p not in ('', '.', '..')]
    clean = Path(*parts) if parts else Path('unnamed.proto')
    stem = clean.with_suffix('')
    key = str(stem)
    count = seen_counts.get(key, 0)
    seen_counts[key] = count + 1
    if count > 0:
        return Path(f'{stem}_{count}')
    return stem


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--binary', type=Path, required=True, help='Path to PE executable/DLL or raw binary')
    parser.add_argument('--out', type=Path, help='Output directory for extracted .desc, .json, .proto, and provenance.json')
    parser.add_argument('--list', action='store_true', help='List all embedded FileDescriptorProto blobs and exit')
    parser.add_argument('--name', help='Extract only the descriptor with this exact .proto filename')
    parser.add_argument('--filter', help='Filter descriptors by glob or substring on filename/package (e.g. "*thx*")')
    parser.add_argument('--exclude-well-known', action='store_true', help='Skip standard google/protobuf/* descriptors')
    args = parser.parse_args(argv)

    binary = args.binary.read_bytes()
    descriptors = extract_all(
        binary,
        name_filter=args.filter,
        exact_name=args.name,
        exclude_well_known=args.exclude_well_known,
    )
    if not descriptors:
        raise SystemExit('No matching embedded FileDescriptorProto descriptors found')

    if args.list or args.out is None:
        print(f"{'Offset':>10}  {'VA':>12}  {'Sec':>6}  {'Size':>7}  {'Syntax':>6}  {'Msg':>3}  {'Svc':>3}  {'RPC':>3}  Name (Package)")
        for d in descriptors:
            va_str = f'{d.va:#x}' if d.va is not None else '-'
            sec_str = d.section or '-'
            pkg_note = f' ({d.package})' if d.package else ''
            print(
                f'{d.file_offset:#10x}  {va_str:>12}  {sec_str:>6}  { len(d.raw):7d}  '
                f'{d.syntax:>6}  {d.message_count:3d}  {d.service_count:3d}  {d.rpc_count:3d}  {d.name}{pkg_note}'
            )
        if args.out is None:
            return 0

    args.out.mkdir(parents=True, exist_ok=True)
    protos_dir = args.out / 'protos'
    seen_counts: dict[str, int] = {}
    manifest_items = []
    descriptor_set_bytes = bytearray()

    for d in descriptors:
        descriptor_set_bytes.extend(b'\x0a' + _encode_varint(len(d.raw)) + d.raw)
        rel_stem = _safe_rel_stem(d.name, seen_counts)
        desc_path = protos_dir / rel_stem.with_suffix('.desc')
        json_path = protos_dir / rel_stem.with_suffix('.json')
        proto_path = protos_dir / rel_stem.with_suffix('.proto')
        desc_path.parent.mkdir(parents=True, exist_ok=True)
        desc_path.write_bytes(d.raw)
        json_path.write_text(json.dumps(d.schema, indent=2) + '\n', encoding='utf-8')
        proto_path.write_text(d.proto_source, encoding='utf-8')
        manifest_items.append({
            'name': d.name,
            'package': d.package,
            'syntax': d.syntax,
            'section': d.section,
            'va': hex(d.va) if d.va is not None else None,
            'file_offset': hex(d.file_offset),
            'size': len(d.raw),
            'descriptor_sha256': d.sha256,
            'messages': d.message_count,
            'enums': d.enum_count,
            'services': d.service_count,
            'rpcs': d.rpc_count,
            'desc_file': str(desc_path.relative_to(args.out)),
            'json_file': str(json_path.relative_to(args.out)),
            'proto_file': str(proto_path.relative_to(args.out)),
        })

    (args.out / 'descriptor_set.pb').write_bytes(bytes(descriptor_set_bytes))
    primary = next(
        (d for d in descriptors if d.name == 'thx_audio_properties.proto'),
        descriptors[0] if len(descriptors) == 1 else None,
    )
    provenance: dict[str, Any] = {
        'source': str(args.binary),
        'source_sha256': hashlib.sha256(binary).hexdigest(),
        'descriptor_count': len(descriptors),
    }
    if primary is not None:
        base_stem = Path(primary.name).stem
        (args.out / f'{base_stem}.desc').write_bytes(primary.raw)
        (args.out / f'{base_stem}.proto').write_text(primary.proto_source, encoding='utf-8')
        (args.out / 'schema.json').write_text(json.dumps(primary.schema, indent=2) + '\n', encoding='utf-8')
        provenance.update({
            'primary_descriptor': primary.name,
            'file_offset': hex(primary.file_offset),
            'va': hex(primary.va) if primary.va is not None else None,
            'size': len(primary.raw),
            'descriptor_sha256': primary.sha256,
        })
    provenance['descriptors'] = manifest_items
    (args.out / 'provenance.json').write_text(json.dumps(provenance, indent=2) + '\n', encoding='utf-8')

    total_msgs = sum(d.message_count for d in descriptors)
    total_rpcs = sum(d.rpc_count for d in descriptors)
    print(
        f'Extracted {len(descriptors)} descriptor(s) ({total_msgs} messages, {total_rpcs} RPCs) -> {args.out}'
    )
    return 0


if __name__ == '__main__':
    sys.exit(main())
