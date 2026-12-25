// Post-processes components built by `wasm-tools component new` for Firefox `components-v4`:
// 1. Strips WIT `use` type re-exports `(export "..." (type (eq N)))` inside the `wasm:js/cast`
//    instance type (SpiderMonkey's `checkCastImport` only allows cast funcs inside `wasm:js/cast`).
// 2. Hoists exported callback resources out of `*-callbacks` interfaces into top-level component
//    exports (`frame-callback`, `[constructor]frame-callback`, `[method]frame-callback.call`, ...),
//    matching SpiderMonkey's `wasm:js/callbacks` convention (`WIT 0.262` has no top-level resource export).
//
// Core module 0 is left byte-for-byte untouched so DWARF source maps remain exact.
//
// Usage: node hoist-callbacks.mjs <component.wasm>
//
// Adapted from Tender's `tenon/tools/hoist-callbacks.mjs` with `wheel-listener` and
// `key-listener` callbacks added (see wit/deps/wasm-js/global.wit).

import { readFileSync, writeFileSync } from "node:fs";

const path = process.argv[2];
if (!path) {
  console.error("Usage: node hoist-callbacks.mjs <component.wasm>");
  process.exit(1);
}

const bytes = readFileSync(path);

function readUleb(buf, pos) {
  let val = 0, shift = 0;
  while (true) {
    const b = buf[pos++];
    val |= (b & 0x7f) << shift;
    if ((b & 0x80) === 0) return [val >>> 0, pos];
    shift += 7;
  }
}

function uleb(n) {
  const out = [];
  let v = n >>> 0;
  do {
    let b = v & 0x7f;
    v >>>= 7;
    if (v !== 0) b |= 0x80;
    out.push(b);
  } while (v !== 0);
  return out;
}

function sleb(n) {
  const out = [];
  let v = n;
  while (true) {
    const b = v & 0x7f;
    v >>= 7;
    if ((v === 0 && (b & 0x40) === 0) || (v === -1 && (b & 0x40) !== 0)) {
      out.push(b);
      return out;
    }
    out.push(b | 0x80);
  }
}

function encStr(s) {
  const b = Buffer.from(s, "utf8");
  return [...uleb(b.length), ...b];
}

function section(id, payload) {
  return Buffer.from([id, ...uleb(payload.length), ...payload]);
}

// Parse top-level component sections (header is 8 bytes: \0asm + version/layer).
if (bytes.subarray(0, 4).toString("binary") !== "\0asm" || bytes[4] !== 0x0d) {
  throw new Error(`${path} is not a WebAssembly Component`);
}

const sections = [];
let p = 8;
while (p < bytes.length) {
  const start = p;
  const id = bytes[p++];
  const [len, payloadStart] = readUleb(bytes, p);
  const end = payloadStart + len;
  sections.push({ id, start, payloadStart, end, raw: bytes.subarray(start, end), payload: bytes.subarray(payloadStart, end) });
  p = end;
}

function readSleb(buf, pos) {
  let val = 0, shift = 0, b;
  do {
    b = buf[pos++];
    val |= (b & 0x7f) << shift;
    shift += 7;
  } while (b & 0x80);
  if (shift < 32 && (b & 0x40)) val |= (~0 << shift);
  return [val, pos];
}

function stripCastTypeExports(typeSecPayload) {
  // Expected: type section with 1 entry, an instance type (`0x42`).
  let o = 0;
  const [count, o1] = readUleb(typeSecPayload, o); o = o1;
  if (count !== 1 || typeSecPayload[o++] !== 0x42) return null;
  const [declCount, o2] = readUleb(typeSecPayload, o); o = o2;

  const typeMap = new Map();
  let oldIdx = 0;
  let newIdx = 0;
  const newDecls = [];
  let changed = false;

  for (let i = 0; i < declCount; i++) {
    const kind = typeSecPayload[o++];
    if (kind === 0x02) {
      // Alias declaration inside instance type: sort + target
      const start = o - 1;
      let sort = typeSecPayload[o++];
      if (sort === 0x00) sort = (sort << 8) | typeSecPayload[o++];
      const target = typeSecPayload[o++];
      if (target === 0x02) {
        [, o] = readUleb(typeSecPayload, o); // outer count
        [, o] = readUleb(typeSecPayload, o); // idx
      } else {
        throw new Error(`Unexpected alias target 0x${target.toString(16)} in cast instance type`);
      }
      if (sort === 0x03) typeMap.set(oldIdx++, newIdx++);
      newDecls.push(...typeSecPayload.subarray(start, o));
    } else if (kind === 0x01) {
      // Type definition inside instance type: own (0x69), borrow (0x68), func (0x40), result (0x65)
      const tag = typeSecPayload[o++];
      if (tag === 0x68 || tag === 0x69) {
        const [t, o3] = readUleb(typeSecPayload, o); o = o3;
        typeMap.set(oldIdx++, newIdx++);
        newDecls.push(0x01, tag, ...uleb(typeMap.get(t)));
      } else if (tag === 0x40) {
        const [nParams, o3] = readUleb(typeSecPayload, o); o = o3;
        const enc = [0x01, 0x40, ...uleb(nParams)];
        for (let j = 0; j < nParams; j++) {
          const [nlen, o4] = readUleb(typeSecPayload, o); o = o4;
          enc.push(...uleb(nlen), ...typeSecPayload.subarray(o, o + nlen)); o += nlen;
          const [vt, o5] = readSleb(typeSecPayload, o); o = o5;
          enc.push(...sleb(vt >= 0 ? typeMap.get(vt) : vt));
        }
        const resKind = typeSecPayload[o++];
        enc.push(resKind);
        if (resKind === 0x00) {
          const [vt, o4] = readSleb(typeSecPayload, o); o = o4;
          enc.push(...sleb(vt >= 0 ? typeMap.get(vt) : vt));
        } else {
          enc.push(typeSecPayload[o++]);
        }
        typeMap.set(oldIdx++, newIdx++);
        newDecls.push(...enc);
      } else if (tag === 0x65) {
        // result<T?, E?>
        const hasOk = typeSecPayload[o++];
        const enc = [0x01, 0x65, hasOk];
        if (hasOk) {
          const [vt, o3] = readSleb(typeSecPayload, o); o = o3;
          enc.push(...sleb(vt >= 0 ? typeMap.get(vt) : vt));
        }
        const hasErr = typeSecPayload[o++];
        enc.push(hasErr);
        if (hasErr) {
          const [vt, o3] = readSleb(typeSecPayload, o); o = o3;
          enc.push(...sleb(vt >= 0 ? typeMap.get(vt) : vt));
        }
        typeMap.set(oldIdx++, newIdx++);
        newDecls.push(...enc);
      } else {
        throw new Error(`Unsupported type tag 0x${tag.toString(16)} in cast instance type`);
      }
    } else if (kind === 0x04) {
      // Export declaration inside instance type
      const nameKind = typeSecPayload[o++];
      const [nlen, o3] = readUleb(typeSecPayload, o); o = o3;
      const nameBytes = typeSecPayload.subarray(o, o + nlen); o += nlen;
      const descKind = typeSecPayload[o++];
      if (descKind === 0x03) {
        // Type export: `(export "..." (type (eq T)))` -> strip!
        const boundKind = typeSecPayload[o++];
        if (boundKind !== 0x00) throw new Error("Expected eq type bound in cast instance type");
        const [eqIdx, o4] = readUleb(typeSecPayload, o); o = o4;
        typeMap.set(oldIdx++, typeMap.get(eqIdx));
        changed = true;
      } else if (descKind === 0x01) {
        // Func export: `(export "..." (func (type F)))`
        const [fIdx, o4] = readUleb(typeSecPayload, o); o = o4;
        newDecls.push(0x04, nameKind, ...uleb(nlen), ...nameBytes, 0x01, ...uleb(typeMap.get(fIdx)));
      } else {
        throw new Error(`Unexpected export desc 0x${descKind.toString(16)} in cast instance type`);
      }
    } else {
      throw new Error(`Unexpected instance decl kind 0x${kind.toString(16)} in cast instance type`);
    }
  }

  if (!changed) return null;
  const newDeclCount = declCount - (oldIdx - newIdx);
  return section(7, [1, 0x42, ...uleb(newDeclCount), ...newDecls]);
}

// 1. Check if this component imports `wasm:js/cast` and strip any WIT `use` type re-exports from its type.
let modified = false;
for (let i = 1; i < sections.length; i++) {
  if (sections[i].id !== 10 || sections[i - 1].id !== 7) continue;
  const buf = sections[i].payload;
  const text = buf.toString("utf8");
  if (text.includes("wasm:js/cast")) {
    const rewritten = stripCastTypeExports(sections[i - 1].payload);
    if (rewritten) {
      sections[i - 1] = { ...sections[i - 1], raw: rewritten };
      modified = true;
    }
  }
}

// 2. Find the `export "app:dom/*-callbacks" (instance $inst)` section.
let cbExportSecIdx = -1;
let cbInstIdx = -1;
for (let i = sections.length - 1; i >= 0; i--) {
  if (sections[i].id !== 11) continue;
  const buf = sections[i].payload;
  let o = 0;
  const [count, o1] = readUleb(buf, o); o = o1;
  if (count !== 1) continue;
  const nameKind = buf[o++]; // 0x00 = plain, 0x01 = url/interface
  const [nlen, o2] = readUleb(buf, o); o = o2;
  const name = buf.subarray(o, o + nlen).toString("utf8"); o += nlen;
  const sort = buf[o++];
  if (sort === 0x05 && name.endsWith("-callbacks")) { // 0x05 = instance
    const [idx] = readUleb(buf, o);
    cbExportSecIdx = i;
    cbInstIdx = idx;
    break;
  }
}

if (cbExportSecIdx < 0) {
  if (modified) {
    writeFileSync(path, Buffer.concat([bytes.subarray(0, 8), ...sections.map((s) => s.raw)]));
  }
  process.exit(0);
}

// Find the `instantiate` section (id = 5) right before the export, and the shim `component` section (id = 4) before it.
const instSecIdx = cbExportSecIdx - 1;
const compSecIdx = cbExportSecIdx - 2;
if (sections[instSecIdx]?.id !== 5 || sections[compSecIdx]?.id !== 4) {
  throw new Error(`Unexpected section layout before callback export in ${path}`);
}

// Parse instantiate args from section 5: `0x00` (instantiate) + compIdx + vec(name, sortidx).
const instArgs = new Map();
{
  const buf = sections[instSecIdx].payload;
  let o = 0;
  const [count, o1] = readUleb(buf, o); o = o1;
  if (count !== 1 || buf[o++] !== 0x00) throw new Error("Expected single component instantiation");
  const [_compIdx, o2] = readUleb(buf, o); o = o2;
  const [argCount, o3] = readUleb(buf, o); o = o3;
  for (let i = 0; i < argCount; i++) {
    const [nlen, o4] = readUleb(buf, o); o = o4;
    const name = buf.subarray(o, o + nlen).toString("utf8"); o += nlen;
    let sort = buf[o++];
    if (sort === 0x00) sort = (sort << 8) | buf[o++]; // core sort
    const [idx, o5] = readUleb(buf, o); o = o5;
    instArgs.set(name, { sort, idx });
  }
}

// Count existing top-level component types in sections [0 .. compSecIdx).
let typeCount = 0;
for (let i = 0; i < compSecIdx; i++) {
  const { id, payload: buf } = sections[i];
  if (id === 7) {
    // Component type section
    const [count] = readUleb(buf, 0);
    typeCount += count;
  } else if (id === 6) {
    // Alias section
    let o = 0;
    const [count, o1] = readUleb(buf, o); o = o1;
    for (let j = 0; j < count; j++) {
      let sort = buf[o++];
      if (sort === 0x00) sort = (sort << 8) | buf[o++];
      if (sort === 0x03) typeCount++;
      const target = buf[o++];
      if (target === 0x00) {
        // export alias: instanceIdx + name
        [, o] = readUleb(buf, o);
        const [nlen, o2] = readUleb(buf, o);
        o = o2 + nlen;
      } else if (target === 0x01) {
        // core export alias: instanceIdx + name
        [, o] = readUleb(buf, o);
        const [nlen, o2] = readUleb(buf, o);
        o = o2 + nlen;
      } else if (target === 0x02) {
        // outer alias: count + idx
        [, o] = readUleb(buf, o);
        [, o] = readUleb(buf, o);
      } else {
        throw new Error(`Unknown alias target 0x${target.toString(16)}`);
      }
    }
  } else if (id === 10) {
    // Import section: check if any import is a component type (externdesc 0x03).
    // In wit-component output every import section has count 1 (or we skip only non-type imports safely).
    let o = 0;
    const [count, o1] = readUleb(buf, o); o = o1;
    for (let j = 0; j < count; j++) {
      const nameKind = buf[o++];
      const [nlen, o2] = readUleb(buf, o); o = o2 + nlen;
      // Optional external-id annotation if nameKind has bit or next byte; wit-component encodes 1 import per section.
      if (count === 1) {
        // Scan only needed if type import: wit-component always wraps types in instances for our worlds.
        if (buf[o] === 0x03) typeCount++;
      }
      break;
    }
  } else if (id === 11) {
    // Export section: only count type exports (sort 0x03).
    let o = 0;
    const [count, o1] = readUleb(buf, o); o = o1;
    for (let j = 0; j < count; j++) {
      const nameKind = buf[o++];
      const [nlen, o2] = readUleb(buf, o); o = o2 + nlen;
      // Skip external-id if nameKind == 0x02 (not used in 1.262; 0x01 is url, 0x00 is plain; external-id is 0x02? Check!)
      if (nameKind === 0x02) {
        const [elen, o3] = readUleb(buf, o); o = o3 + elen;
      }
      const sort = buf[o++];
      if (sort === 0x03) typeCount++;
      break;
    }
  }
}

// Build top-level sections hoisting each callback resource found in `instArgs`.
const CALLBACK_SPECS = [
  { name: "frame-callback", paramName: "time", kind: "f64" },
  { name: "event-listener", paramName: "event", kind: "borrow", typeArg: "import-type-event" },
  { name: "mouse-listener", paramName: "event", kind: "borrow", typeArg: "import-type-mouse-event" },
  { name: "wheel-listener", paramName: "event", kind: "borrow", typeArg: "import-type-wheel-event" },
  { name: "key-listener", paramName: "event", kind: "borrow", typeArg: "import-type-keyboard-event" },
];

const newSections = [];
for (const spec of CALLBACK_SPECS) {
  const resType = instArgs.get(`import-type-${spec.name}`);
  const ctorFn = instArgs.get(`import-constructor-${spec.name}`);
  const callFn = instArgs.get(`import-method-${spec.name}-call`);
  if (!resType || !ctorFn || !callFn) continue;

  // 1. Export the resource type at top level: `(export $t_exp "<name>" (type $resType))`
  const exportedTypeIdx = typeCount++;
  newSections.push(section(11, [
    1,
    0x00, ...encStr(spec.name),
    0x03, ...uleb(resType.idx),
    0x00, // no type ascription
  ]));

  // 2. Define `(own $exportedTypeIdx)` and `(func (param "closure-ptr" u64) (result (own)))`
  // Component Model primitive encodings: u64 = 0x77, f64 = 0x75.
  const ownIdx = typeCount++;
  const ctorTypeIdx = typeCount++;
  newSections.push(section(7, [
    2,
    0x69, ...uleb(exportedTypeIdx),
    0x40, 1, ...encStr("closure-ptr"), 0x77, 0x00, ...sleb(ownIdx),
  ]));
  newSections.push(section(11, [
    1,
    0x00, ...encStr(`[constructor]${spec.name}`),
    0x01, ...uleb(ctorFn.idx),
    0x01, 0x01, ...uleb(ctorTypeIdx),
  ]));

  // 3. Define `(borrow $exportedTypeIdx)`, optional `(borrow $argType)`, and `call` func type.
  const borrowSelfIdx = typeCount++;
  if (spec.kind === "f64") {
    const callTypeIdx = typeCount++;
    newSections.push(section(7, [
      2,
      0x68, ...uleb(exportedTypeIdx),
      0x40, 2, ...encStr("self"), ...sleb(borrowSelfIdx), ...encStr(spec.paramName), 0x75, 0x01, 0x00,
    ]));
    newSections.push(section(11, [
      1,
      0x00, ...encStr(`[method]${spec.name}.call`),
      0x01, ...uleb(callFn.idx),
      0x01, 0x01, ...uleb(callTypeIdx),
    ]));
  } else {
    const argType = instArgs.get(spec.typeArg);
    if (!argType) throw new Error(`Missing ${spec.typeArg} for ${spec.name}`);
    const borrowArgIdx = typeCount++;
    const callTypeIdx = typeCount++;
    newSections.push(section(7, [
      3,
      0x68, ...uleb(exportedTypeIdx),
      0x68, ...uleb(argType.idx),
      0x40, 2, ...encStr("self"), ...sleb(borrowSelfIdx), ...encStr(spec.paramName), ...sleb(borrowArgIdx), 0x01, 0x00,
    ]));
    newSections.push(section(11, [
      1,
      0x00, ...encStr(`[method]${spec.name}.call`),
      0x01, ...uleb(callFn.idx),
      0x01, 0x01, ...uleb(callTypeIdx),
    ]));
  }
}

// Reassemble: header + sections before shim + new hoisted sections + trailing custom sections (producers, etc.).
const out = Buffer.concat([
  bytes.subarray(0, 8),
  ...sections.slice(0, compSecIdx).map((s) => s.raw),
  ...newSections,
  ...sections.slice(cbExportSecIdx + 1).map((s) => s.raw),
]);
writeFileSync(path, out);
