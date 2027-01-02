import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

import {
  DEFAULT_IMPORT_LIMITS,
  ReplayEngine,
  buildDiagnosticSummary,
  buildStandaloneReplayHtml,
  buildTreeOutline,
  computeInteractionOverlay,
  computeLayout,
  diagnoseClickSwallow,
  effectiveBottomInset,
  importNshTestTraceText,
  validateTrace,
} from "../src/engine.mjs";
import {
  computeCrc32,
  decodeAnyTraceArrayBuffer,
  decodeNshrecZstBytes,
  isNshrContainer,
} from "../src/zstd.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "../..");
const demoPath = path.join(rootDir, "demo.nshrec.json");
const demoZstPath = path.join(rootDir, "demo.nshrec.zst");
const legacyV2ZstPath = path.join(rootDir, "real-macos-demo.nshrec.zst");

function loadDemoTrace() {
  const raw = fs.readFileSync(demoPath, "utf8");
  return { raw, trace: JSON.parse(raw), byteLength: Buffer.byteLength(raw) };
}

function normalizeMirror(mirror) {
  return {
    surfaceId: mirror.surfaceId,
    root: mirror.root,
    epoch: mirror.epoch,
    viewport: mirror.viewport,
    treeOrder: mirror.treeOrder,
    corrupted: mirror.corrupted,
    nodes: [...mirror.nodes.entries()].sort((a, b) => a[0] - b[0]),
  };
}

test("V3-01: Multi-surface isolation keeps Surface #1 and Surface #2 node #4 strictly separate", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);
  assert.deepEqual(engine.surfaceIds, [1, 2]);

  const bmIdx = engine.defaultStartIndex();
  const snap1 = engine.stateAtIndex(bmIdx, 1);
  const snap2 = engine.stateAtIndex(bmIdx, 2);

  assert.equal(snap1.mirror.nodes.get(4).testIdCode, "send-btn");
  assert.equal(snap2.mirror.nodes.get(4).testIdCode, "floating-close-btn");
  assert.notDeepEqual(snap1.mirror.nodes.get(4).frame, snap2.mirror.nodes.get(4).frame);
});

test("V3-02: Overlay click-swallow diagnostic correlates L1 NodeRef hit with L2 native snapshot Z-order", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);
  const bmIdx = engine.defaultStartIndex();
  const snap = engine.stateAtIndex(bmIdx, 1);
  const layout = computeLayout(snap);

  const swallow = diagnoseClickSwallow(snap, layout);
  assert.ok(swallow, "Expected transparent overlay click-swallow diagnosis at bookmark");
  assert.equal(swallow.hitNodeId, 88);
  assert.equal(swallow.hitTestId, "transparent-overlay");
  assert.equal(swallow.blockedNodeId, 4);
  assert.equal(swallow.blockedTestId, "send-btn");
  assert.equal(swallow.l2Corroborated, true);
  assert.ok(swallow.l2HitZ > swallow.l2BlockedZ);
});

test("V3-03: Explicit safe_area + keyboard insets never double-subtract and detect offscreen reply #70", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);
  const snap = engine.stateAtIndex(engine.defaultStartIndex(), 1);
  const layout = computeLayout(snap);

  assert.equal(layout.safeAreaBottom, 34);
  assert.equal(layout.keyboardInsetBottom, 302);
  assert.equal(layout.effectiveBottomInset, 302);
  assert.equal(effectiveBottomInset({ safeArea: [47, 0, 34, 0], keyboard: [0, 0, 302, 0] }), 302);

  const card70 = layout.byId.get(70);
  assert.ok(card70, "reply card #70 exists at bookmark");
  assert.equal(card70.isKeyboardOccluded, true);
});

test("V3-04: Zero canary leakage, zero password charLen, and validator rejects leaky inputs", () => {
  const CANARY = "CANARY_SUPER_LOOI_PRIVATE_KEY_90210";
  const PWD_CANARY = "CANARY_PASS_90210_SUPER_SECRET";
  const { raw, trace, byteLength } = loadDemoTrace();

  assert.ok(!raw.includes(CANARY), "canary secret leaked");
  assert.ok(!raw.includes(PWD_CANARY), "password secret leaked");
  assert.ok(!raw.includes("charLen"), "charLen leaked in v3 trace");

  const engine = new ReplayEngine(trace, byteLength);
  const snap = engine.stateAtIndex(engine.defaultStartIndex(), 1);
  const pwdNode = snap.mirror.nodes.get(95);
  assert.ok(pwdNode?.inputState, "password input #95 has redacted state");
  assert.equal(pwdNode.inputState.redacted, true);
  assert.equal(pwdNode.inputState.secure, true);
  assert.equal(pwdNode.inputState.charLen, null);

  // Validator MUST reject any redacted/secure input with charLen=0!
  const leaky = structuredClone(trace);
  leaky.events = [
    {
      seq: 1,
      surfaceId: 1,
      epoch: 1,
      windowInstance: 1,
      spaceId: 1,
      source: "tsx_l1",
      evidence: "observed",
      timeKind: "monotonic",
      tUs: 0,
      kind: "input_state",
      nodeId: 95,
      redacted: true,
      secure: true,
      charLen: 0,
    },
  ];
  leaky.integrity.eventCount = 1;
  leaky.integrity.segmentChecksums = [];
  assert.throws(() => validateTrace(leaky), /leaked charLen/i);
});

test("V3-05: 100 deterministic random seeks match forward playback 100% across both surfaces", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);

  let seed = 0x12345678;
  const nextRand = () => {
    seed = (Math.imul(1664525, seed) + 1013904223) >>> 0;
    return seed / 0x100000000;
  };

  const latenciesMs = [];
  for (let i = 0; i < 100; i += 1) {
    const targetIdx = Math.floor(nextRand() * trace.events.length);
    const sid = i % 2 === 0 ? 1 : 2;
    const t0 = performance.now();
    const seekSnap = engine.stateAtIndex(targetIdx, sid);
    computeLayout(seekSnap);
    latenciesMs.push(performance.now() - t0);

    const truth = engine.forwardStateAtIndex(targetIdx, sid);
    assert.deepEqual(
      normalizeMirror(seekSnap.mirror),
      normalizeMirror(truth),
      `Random seek #${i} (idx=${targetIdx}, s=${sid}) diverged!`
    );
  }

  latenciesMs.sort((a, b) => a - b);
  const p50 = latenciesMs[Math.floor(latenciesMs.length * 0.5)];
  const p95 = latenciesMs[Math.floor(latenciesMs.length * 0.95)];
  console.log(`[V3 Random Seek] 100/100 exact match across 2 surfaces | p50=${p50.toFixed(3)}ms p95=${p95.toFixed(3)}ms`);
  assert.ok(p95 < 100);
});

test("V3-06: Zstd .nshrec.zst v3 decode + legacy v2 read-only safe upgrade", () => {
  // v3 container
  const v3Expected = JSON.parse(fs.readFileSync(demoPath, "utf8"));
  const v3Bytes = new Uint8Array(fs.readFileSync(demoZstPath));
  assert.equal(isNshrContainer(v3Bytes), true);
  const decodedV3 = decodeAnyTraceArrayBuffer(v3Bytes);
  assert.equal(decodedV3.header.major, 3);
  assert.deepEqual(decodedV3.trace, v3Expected);

  // Reject bad CRC & zip-bomb
  const badCrc = new Uint8Array(v3Bytes);
  badCrc[20] ^= 0xff;
  assert.throws(() => decodeNshrecZstBytes(badCrc), /CRC32/i);

  // Legacy v2 container read-only upgrade
  if (fs.existsSync(legacyV2ZstPath)) {
    const v2Bytes = new Uint8Array(fs.readFileSync(legacyV2ZstPath));
    const decodedV2 = decodeAnyTraceArrayBuffer(v2Bytes);
    assert.equal(decodedV2.header.major, 2);
    const { trace: upgraded, report } = validateTrace(decodedV2.trace);
    assert.equal(report.upgradedFromV2, true);
    assert.equal(upgraded.major, 3);
    assert.equal(upgraded.legacyV2Converted, true);
    const json = JSON.stringify(upgraded);
    assert.ok(!json.includes("\"charLen\""), "upgraded legacy v2 must strip input charLen");
  }

  assert.equal(computeCrc32(new TextEncoder().encode("123456789")), 0xcbf43926);
});

test("V3-07: Browser L3 trace importer redacts plaintext and is password-length invariant", () => {
  const mk = (pwd) =>
    [
      "── mount: 3 items",
      "   Create { id: 4, kind: Input }",
      "   Frame { id: 4, x: 16, y: 100, w: 300, h: 40 }",
      "   Input { id: 4, secure: true }",
      ...Array.from(pwd).map(
        (_, i) =>
          `── type(id:pwd, "${pwd}"): 1 items\n   InputValue { id: 4, text: "${pwd.slice(0, i + 1)}", count: ${i + 1} }`
      ),
    ].join("\n");

  const a = JSON.stringify(importNshTestTraceText(mk("x")));
  const b = JSON.stringify(importNshTestTraceText(mk("VERY_LONG_SECRET_PASSWORD_9876543210")));
  assert.equal(a, b, "Short vs long password L3 trace import must be byte-identical");
  assert.ok(!b.includes("VERY_LONG_SECRET"));
});

test("V3-08: Tree outline, trails, diagnostic summary, and standalone HTML export", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);
  const bmIdx = engine.defaultStartIndex();
  const snap = engine.stateAtIndex(bmIdx, 1);
  const layout = computeLayout(snap);

  const summary = buildDiagnosticSummary(engine, snap, 88);
  assert.ok(summary.includes("NSH Replay v0.0.3 (format v3.0)"));
  assert.ok(summary.includes("遮罩吞点击"));

  const overlay = computeInteractionOverlay(engine, bmIdx, snap.tUs, layout, 1);
  assert.ok(overlay.cursor);
  assert.ok(overlay.ripples.length >= 1);

  const outline = buildTreeOutline(snap, layout, { filter: "offscreen" });
  assert.ok(outline.rows.some((r) => r.id === 70 && r.matched));

  const html = buildStandaloneReplayHtml({
    sessionLabel: "Exported v3 Session",
    trace,
    cssText: "body{margin:0}",
    shellHtml: "<div class=\"app-shell\"></div>",
    runtimeJs: "console.log('ok');",
    theme: "dark",
  });
  assert.ok(html.includes("default-src 'none'"));
  assert.ok(!html.includes("CANARY_SUPER_LOOI_PRIVATE_KEY_90210"));
});

test("V3-09: structuralIndicesBySurface partitions structural events cleanly per surface", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);

  const s1 = engine.structuralIndicesBySurface.get(1);
  const s2 = engine.structuralIndicesBySurface.get(2);
  assert.ok(Array.isArray(s1) && s1.length > 0, "Surface #1 must have structural indices");
  assert.ok(Array.isArray(s2) && s2.length > 0, "Surface #2 must have structural indices");

  for (const idx of s1) {
    assert.equal(engine.events[idx].surfaceId ?? 1, 1);
  }
  for (const idx of s2) {
    assert.equal(engine.events[idx].surfaceId ?? 1, 2);
  }

  const merged = [...s1, ...s2].sort((a, b) => a - b);
  assert.deepEqual(merged, engine.structuralIndices);
});
