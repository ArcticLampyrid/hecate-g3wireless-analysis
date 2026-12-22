// Process-local fake-HID shim, side-effect isolation guards, one-shot probes,
// and signature-based in-memory gates for Windows PE dynamic analysis.
//
// Defaults to the HECATE G3 Wireless controller profile so existing runs work
// out of the box, while accepting full scene overrides via `rpc.exports.configure()`.
'use strict';

const keepAlive = [];
const handles = new Map();
const contexts = new Map();
const hookedAddresses = new Set();
const installedProbes = [];
const patchedGates = [];
let contextHookAttached = false;

const audit = {
  hid: false,
  fileGuard: false,
  ioctlGuard: false,
  network: false,
};

const DEFAULT_CONFIG = {
  hid: {
    path: '\\\\?\\hid#vid_35bb&pid_a21f&mi_03&col02#HECATE_FAKE_ONLY#{00000000-0000-0000-0000-000000000000}',
    vid: 0x35bb,
    pid: 0xa21f,
    release: 0x0100,
    serial: 'FAKE_ONLY_NOT_HARDWARE',
    manufacturer: 'HECATE FAKE LAB',
    product: 'HECATE G3 FAKE ONLY',
    usagePage: 0xff02,
    usage: 0x0002,
    interfaceNumber: 3,
    busType: 1,
    reportSize: 64,
    framing: {
      header: [0xe0, 0x35, 0xbb],
      lengthOffset: 3,
      commandOffset: 4,
      replies: {
        '0': [1, 100, 1, 1, 1, 4, 1, 0, 8],
        '1': [100, 1],
        '2': [0x11, 0x22, 0x33, 0x44, 0x55, 0x66],
      },
      defaultAckPayload: [0],
    },
  },
  guards: {
    blockedDllExports: {
      'jl_firmware_upgrade_x64.dll': [
        'JL_upgradeDevice',
        'JL_upgradeDeviceByPath',
        'JL_queryDeviceDesc',
        'JL_queryDeviceDescByPath',
      ],
    },
  },
  driver: {
    module: 'HECATE.exe',
    contextHookRva: 0xa6870,
    setterRva: 0xa6dc0,
    argMode: 'qvariant_int',
    allowedProperties: [6, 7, 8, 10, 11, 12, 13, 14, 28],
  },
};

let config = JSON.parse(JSON.stringify(DEFAULT_CONFIG));

const emit = (event, fields = {}) => send({ event, ...fields });
const hold = value => (keepAlive.push(value), value);
const allocUtf8 = text => hold(Memory.allocUtf8String(text));
const allocUtf16 = text => hold(Memory.allocUtf16String(text));
const errorText = allocUtf16('fake HID / blocked real device operation');

function toHex(bytes) {
  return Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
}

function fromHex(hexString) {
  const clean = hexString.replace(/\s+/g, '');
  const out = [];
  for (let i = 0; i < clean.length; i += 2) {
    out.push(parseInt(clean.slice(i, i + 2), 16));
  }
  return out;
}

// Build a 64-bit Windows `struct hid_device_info` (80 bytes) in process memory:
//   +0x00 char *path
//   +0x08 uint16_t vendor_id
//   +0x0a uint16_t product_id
//   +0x10 wchar_t *serial_number
//   +0x18 uint16_t release_number
//   +0x20 wchar_t *manufacturer_string
//   +0x28 wchar_t *product_string
//   +0x30 uint16_t usage_page
//   +0x32 uint16_t usage
//   +0x34 int32_t interface_number
//   +0x38 struct hid_device_info *next
//   +0x40 int32_t bus_type
function buildHidDeviceInfo(hidCfg) {
  const info = hold(Memory.alloc(80));
  info.writeByteArray(new Uint8Array(80));
  info.writePointer(allocUtf8(hidCfg.path));
  info.add(0x08).writeU16(hidCfg.vid);
  info.add(0x0a).writeU16(hidCfg.pid);
  info.add(0x10).writePointer(allocUtf16(hidCfg.serial));
  info.add(0x18).writeU16(hidCfg.release ?? 0x0100);
  info.add(0x20).writePointer(allocUtf16(hidCfg.manufacturer));
  info.add(0x28).writePointer(allocUtf16(hidCfg.product));
  info.add(0x30).writeU16(hidCfg.usagePage ?? 0xff00);
  info.add(0x32).writeU16(hidCfg.usage ?? 0x0001);
  info.add(0x34).writeS32(hidCfg.interfaceNumber ?? 0);
  info.add(0x38).writePointer(ptr(0));
  info.add(0x40).writeU32(hidCfg.busType ?? 1);
  return info;
}

let deviceInfoPtr = buildHidDeviceInfo(config.hid);

function replaceExport(module, name, retType, argTypes, implementation) {
  const address = module.findExportByName(name);
  if (address === null || hookedAddresses.has(address.toString())) {
    return false;
  }
  const callback = hold(new NativeCallback(implementation, retType, argTypes));
  Interceptor.replace(address, callback);
  hookedAddresses.add(address.toString());
  emit('hook', { module: module.name, name });
  return true;
}

function isKernelDeviceNamespace(pathText) {
  const lower = pathText.toLowerCase();
  return (
    (lower.startsWith('\\\\?\\') || lower.startsWith('\\\\.\\')) &&
    !/^\\\\\?\\[a-z]:\\/.test(lower)
  );
}

function readCString(pointer, unicode) {
  try {
    return unicode ? pointer.readUtf16String() : pointer.readUtf8String();
  } catch (_) {
    return '';
  }
}

function copyWideString(dest, maxChars, text) {
  if (dest.isNull() || Number(maxChars) <= 0) {
    return -1;
  }
  const clipped = String(text ?? '').slice(0, Math.max(0, Number(maxChars) - 1));
  dest.writeUtf16String(clipped);
  return 0;
}

function buildSyntheticReply(data, hidCfg) {
  const framing = hidCfg.framing;
  if (!framing) {
    return null;
  }
  const header = framing.header ?? [];
  for (let i = 0; i < header.length; i++) {
    if (data[i] !== header[i]) {
      return null;
    }
  }
  const cmdOffset = framing.commandOffset ?? header.length + 1;
  const lenOffset = framing.lengthOffset ?? header.length;
  if (data.length <= Math.max(cmdOffset, lenOffset)) {
    return null;
  }
  const command = data[cmdOffset];
  const replies = framing.replies ?? {};
  let payload = replies[String(command)] ?? replies['0x' + command.toString(16)];
  if (payload === undefined) {
    if (data[lenOffset] > 1 && Array.isArray(framing.defaultAckPayload)) {
      payload = framing.defaultAckPayload; // synthetic ACK, not firmware validation
    } else {
      payload = [];
    }
  }
  const reportSize = hidCfg.reportSize ?? 64;
  const reply = [...header, payload.length + 1, command, ...payload];
  while (reply.length < reportSize) {
    reply.push(0);
  }
  return reply.slice(0, reportSize);
}

function fakeRead(handle, output, length, timeout) {
  const state = handles.get(handle.toString());
  if (state === undefined) {
    return -1;
  }
  if (state.queue.length === 0) {
    Thread.sleep(Math.min(Math.max(timeout, 0), 10) / 1000);
    return 0;
  }
  const data = state.queue.shift();
  if (Number(length) < data.length) {
    return -1;
  }
  output.writeByteArray(data);
  emit('synthetic_reply', { hex: toHex(data) });
  return data.length;
}

function fakeWrite(handle, input, length) {
  const state = handles.get(handle.toString());
  if (state === undefined) {
    return -1;
  }
  const size = Number(length);
  const maxReport = config.hid.reportSize ?? 64;
  if (size < 1 || size > maxReport) {
    return -1;
  }
  const data = Array.from(new Uint8Array(input.readByteArray(size)));
  emit('controller_write', {
    hex: toHex(data),
    size,
    hardware_forwarded: false,
  });
  const reply = buildSyntheticReply(data, config.hid);
  if (reply === null) {
    return -1;
  }
  state.queue.push(reply);
  return size;
}

function onModuleLoaded(module) {
  const name = module.name.toLowerCase();

  if (name === 'kernelbase.dll') {
    for (const [suffix, unicode] of [['W', true], ['A', false]]) {
      const address = module.findExportByName('CreateFile' + suffix);
      if (address === null) continue;
      const original = new NativeFunction(address, 'pointer', [
        'pointer', 'uint', 'uint', 'pointer', 'uint', 'uint', 'pointer',
      ]);
      replaceExport(
        module,
        'CreateFile' + suffix,
        'pointer',
        ['pointer', 'uint', 'uint', 'pointer', 'uint', 'uint', 'pointer'],
        (path, access, share, security, creation, flags, template) => {
          const text = readCString(path, unicode);
          if (isKernelDeviceNamespace(text)) {
            emit('blocked_device_open', { path: text });
            return ptr('0xffffffffffffffff');
          }
          return original(path, access, share, security, creation, flags, template);
        }
      );
    }
    audit.fileGuard = true;

    replaceExport(
      module,
      'DeviceIoControl',
      'int',
      ['pointer', 'uint', 'pointer', 'uint', 'pointer', 'uint', 'pointer', 'pointer'],
      () => {
        emit('blocked_ioctl');
        return 0;
      }
    );
    audit.ioctlGuard = true;

    replaceExport(
      module,
      'CreateProcessW',
      'int',
      ['pointer', 'pointer', 'pointer', 'pointer', 'bool', 'uint', 'pointer', 'pointer', 'pointer', 'pointer'],
      () => {
        emit('blocked_child_process');
        return 0;
      }
    );
  }

  if (name === 'ws2_32.dll') {
    for (const socketName of ['WSASocketW', 'WSASocketA']) {
      replaceExport(module, socketName, 'pointer', ['int', 'int', 'int', 'pointer', 'uint', 'uint'], () => {
        emit('blocked_socket');
        return ptr('0xffffffffffffffff');
      });
    }
    replaceExport(module, 'socket', 'pointer', ['int', 'int', 'int'], () => {
      emit('blocked_socket');
      return ptr('0xffffffffffffffff');
    });
    replaceExport(module, 'connect', 'int', ['pointer', 'pointer', 'int'], () => {
      emit('blocked_connect');
      return -1;
    });
    replaceExport(module, 'WSAConnect', 'int', ['pointer', 'pointer', 'int', 'pointer', 'pointer', 'pointer', 'pointer'], () => -1);
    audit.network = true;
  }

  if (name === 'advapi32.dll') {
    replaceExport(module, 'RegSetValueExW', 'uint', ['pointer', 'pointer', 'uint', 'uint', 'pointer', 'uint'], () => {
      emit('blocked_registry_write');
      return 5;
    });
  }

  const blockedMap = config.guards?.blockedDllExports ?? {};
  if (Object.prototype.hasOwnProperty.call(blockedMap, name)) {
    for (const exportName of blockedMap[name]) {
      replaceExport(module, exportName, 'int', [], () => {
        emit('blocked_upgrade_library', { module: module.name, name: exportName });
        return -1;
      });
    }
  }

  if (name === 'hidapi.dll') {
    replaceExport(module, 'hid_enumerate', 'pointer', ['uint16', 'uint16'], (vid, pid) => {
      emit('enumerate', { vid, pid });
      const matchVid = vid === 0 || vid === config.hid.vid;
      const matchPid = pid === 0 || pid === config.hid.pid;
      return matchVid && matchPid ? deviceInfoPtr : ptr(0);
    });
    replaceExport(module, 'hid_free_enumeration', 'void', ['pointer'], () => {});
    replaceExport(module, 'hid_init', 'int', [], () => 0);
    replaceExport(module, 'hid_exit', 'int', [], () => 0);
    replaceExport(module, 'hid_open_path', 'pointer', ['pointer'], path => {
      const text = path.readUtf8String();
      if (text !== config.hid.path) {
        emit('refused_hid_path', { path: text });
        return ptr(0);
      }
      const handle = hold(Memory.alloc(8));
      handles.set(handle.toString(), { queue: [] });
      emit('fake_open', { path: text });
      return handle;
    });
    replaceExport(module, 'hid_open', 'pointer', ['uint16', 'uint16', 'pointer'], () => ptr(0));
    replaceExport(module, 'hid_close', 'void', ['pointer'], handle => {
      emit('fake_close');
      handles.delete(handle.toString());
    });
    replaceExport(module, 'hid_write', 'int', ['pointer', 'pointer', 'uint64'], fakeWrite);
    replaceExport(module, 'hid_read_timeout', 'int', ['pointer', 'pointer', 'uint64', 'int'], fakeRead);
    replaceExport(module, 'hid_read', 'int', ['pointer', 'pointer', 'uint64'], (h, p, n) => fakeRead(h, p, n, 0));
    replaceExport(module, 'hid_get_manufacturer_string', 'int', ['pointer', 'pointer', 'uint64'], (_, buf, len) =>
      copyWideString(buf, len, config.hid.manufacturer)
    );
    replaceExport(module, 'hid_get_product_string', 'int', ['pointer', 'pointer', 'uint64'], (_, buf, len) =>
      copyWideString(buf, len, config.hid.product)
    );
    replaceExport(module, 'hid_get_serial_number_string', 'int', ['pointer', 'pointer', 'uint64'], (_, buf, len) =>
      copyWideString(buf, len, config.hid.serial)
    );
    replaceExport(module, 'hid_error', 'pointer', ['pointer'], () => errorText);
    replaceExport(module, 'hid_send_feature_report', 'int', ['pointer', 'pointer', 'uint64'], () => {
      emit('feature_send_refused');
      return -1;
    });
    replaceExport(module, 'hid_get_feature_report', 'int', ['pointer', 'pointer', 'uint64'], () => {
      emit('feature_get_refused');
      return -1;
    });
    replaceExport(module, 'hid_get_input_report', 'int', ['pointer', 'pointer', 'uint64'], () => -1);
    replaceExport(module, 'hid_set_nonblocking', 'int', ['pointer', 'int'], () => 0);
    audit.hid = true;
  }
}

function attachDriverContextHook() {
  if (contextHookAttached || !config.driver?.module || config.driver.contextHookRva == null) {
    return false;
  }
  const app = Process.findModuleByName(config.driver.module);
  if (app === null) {
    return false;
  }
  const target = app.base.add(ptr(config.driver.contextHookRva));
  Interceptor.attach(target, {
    onEnter(args) {
      if (audit.hid && handles.size > 0) {
        const index = args[1].toInt32();
        contexts.set(index, args[0]);
        emit('query_context', {
          index,
          property: args[2].toInt32(),
          pointer: args[0].toString(),
        });
      }
    },
  });
  contextHookAttached = true;
  return true;
}

Process.attachModuleObserver({ onAdded: onModuleLoaded });
attachDriverContextHook();

rpc.exports = {
  state() {
    return {
      audit,
      contexts: Array.from(contexts.keys()),
      fake_handles: handles.size,
      fakePath: config.hid.path,
      fakeSerial: config.hid.serial,
      probes: installedProbes.length,
      gates: patchedGates.length,
    };
  },

  configure(overrides = {}) {
    if (overrides.hid) {
      config.hid = {
        ...config.hid,
        ...overrides.hid,
        framing: overrides.hid.framing
          ? { ...config.hid.framing, ...overrides.hid.framing }
          : config.hid.framing,
      };
      deviceInfoPtr = buildHidDeviceInfo(config.hid);
    }
    if (overrides.guards) {
      config.guards = { ...config.guards, ...overrides.guards };
      for (const mod of Process.enumerateModules()) {
        onModuleLoaded(mod);
      }
    }
    if (overrides.driver !== undefined) {
      config.driver = overrides.driver ? { ...config.driver, ...overrides.driver } : null;
      attachDriverContextHook();
    }
    emit('configured', {
      vid: config.hid.vid,
      pid: config.hid.pid,
      path: config.hid.path,
      driverModule: config.driver?.module ?? null,
    });
    return rpc.exports.state();
  },

  enqueueReply(hexString) {
    const bytes = fromHex(hexString);
    for (const state of handles.values()) {
      state.queue.push(bytes);
    }
    emit('enqueued_reply', { hex: toHex(bytes), handles: handles.size });
    return handles.size;
  },

  invoke(property, value) {
    if (!audit.hid || !audit.fileGuard || !audit.ioctlGuard || !audit.network || contexts.size === 0) {
      throw new Error('Isolation guards or fake-connected controller context missing');
    }
    const drv = config.driver;
    if (!drv || drv.setterRva == null) {
      throw new Error('No internal setter configured in driver profile');
    }
    if (Array.isArray(drv.allowedProperties) && !drv.allowedProperties.includes(property)) {
      throw new Error('Property ' + property + ' outside configured allowlist');
    }
    if (!Number.isInteger(value) || value < 0 || value > 255) {
      throw new Error('Setter value must be an integer in 0..255');
    }
    const app = Process.getModuleByName(drv.module);
    const [index, context] = Array.from(contexts.entries())[0];
    emit('builder_invocation', {
      property,
      value,
      index,
      origin: 'direct internal call, NOT UI click',
    });

    if ((drv.argMode ?? 'qvariant_int') === 'qvariant_int') {
      const variant = Memory.alloc(32);
      variant.writeByteArray(new Uint8Array(32));
      const qt = Process.getModuleByName('Qt6Core.dll');
      const construct = new NativeFunction(qt.getExportByName('??0QVariant@@QEAA@H@Z'), 'pointer', ['pointer', 'int']);
      const destroy = new NativeFunction(qt.getExportByName('??1QVariant@@QEAA@XZ'), 'void', ['pointer']);
      construct(variant, value);
      const setter = new NativeFunction(app.base.add(ptr(drv.setterRva)), 'bool', ['pointer', 'int', 'int', 'pointer']);
      const result = setter(context, index, property, variant);
      destroy(variant);
      return { property, value, result };
    }

    const setter = new NativeFunction(app.base.add(ptr(drv.setterRva)), 'bool', ['pointer', 'int', 'int', 'int']);
    const result = setter(context, index, property, value);
    return { property, value, result };
  },

  // One-shot or bounded observation breakpoint without mutating program state.
  installProbe(spec) {
    const mod = Process.getModuleByName(spec.module);
    const rva = Number(spec.rva);
    const maxHits = Number(spec.maxHits ?? 1);
    const target = mod.base.add(rva);
    let hits = 0;
    const listener = Interceptor.attach(target, {
      onEnter(args) {
        this.rcx = args[0];
        this.rdx = args[1];
        this.r8 = args[2];
        this.r9 = args[3];
      },
      onLeave(retval) {
        hits += 1;
        emit('probe_hit', {
          module: mod.name,
          rva: '0x' + rva.toString(16),
          hit: hits,
          rcx: this.rcx.toString(),
          rdx: this.rdx.toString(),
          r8: this.r8.toString(),
          r9: this.r9.toString(),
          retval: retval.toString(),
        });
        if (maxHits > 0 && hits >= maxHits) {
          listener.detach();
        }
      },
    });
    installedProbes.push({ module: mod.name, rva, maxHits });
    emit('probe_installed', { module: mod.name, rva: '0x' + rva.toString(16), maxHits });
    return { module: mod.name, address: target.toString(), maxHits };
  },

  // Signature-based in-memory branch relaxation (scans `.text`, never patches disk).
  patchSignature(spec) {
    const mod = Process.getModuleByName(spec.module);
    const textSection = mod.enumerateSections().find(s => s.name === '.text') ?? {
      base: mod.base,
      size: mod.size,
    };
    const matches = Memory.scanSync(textSection.base, textSection.size, spec.pattern);
    if (matches.length === 0) {
      throw new Error('Signature not found in ' + mod.name + ': ' + spec.pattern);
    }
    if (!spec.allowMultiple && matches.length > 1) {
      throw new Error('Ambiguous signature (' + matches.length + ' matches) in ' + mod.name);
    }
    const offset = Number(spec.patchOffset ?? 0);
    const expected = spec.expectedByte != null ? Number(spec.expectedByte) : null;
    const patched = Number(spec.patchedByte);
    const applied = [];
    for (const m of matches) {
      const patchAddr = m.address.add(offset);
      const current = patchAddr.readU8();
      if (expected !== null && current !== expected) {
        throw new Error(
          'Unexpected byte at ' + patchAddr + ': got 0x' + current.toString(16) + ', expected 0x' + expected.toString(16)
        );
      }
      Memory.patchCode(patchAddr, 1, code => {
        code.writeU8(patched);
      });
      const rva = patchAddr.sub(mod.base);
      applied.push({ address: patchAddr.toString(), rva: '0x' + rva.toString(16), from: current, to: patched });
    }
    patchedGates.push(...applied);
    emit('signature_gate_patched', { module: mod.name, pattern: spec.pattern, applied });
    return applied;
  },
};

// Provide snake_case aliases alongside camelCase RPC exports for compatibility across Frida bindings.
rpc.exports.enqueue_reply = rpc.exports.enqueueReply;
rpc.exports.install_probe = rpc.exports.installProbe;
rpc.exports.patch_signature = rpc.exports.patchSignature;

emit('agent_ready', {
  audit,
  scope: 'synthetic device only; real hardware I/O and controller network blocked',
});
