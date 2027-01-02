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

function makeSyntheticTrace(events) {
  return {
    version: "3.0",
    major: 3,
    minor: 0,
    sessionId: "sess_topology_test",
    appVersion: "test 0.0.3",
    platform: "Test",
    title: "Topology Parity Test",
    surfaces: {
      "1": {
        surfaceId: 1,
        windowInstance: 1,
        spaceId: 1,
        root: 0,
        kind: "main_window",
        labelCode: "main",
        viewport: {
          w: 390,
          h: 844,
          insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] },
          scaleFactor: 1,
        },
      },
    },
    integrity: {
      status: "complete",
      gapCount: 0,
      lostOps: 0,
      evictedKeyframes: 0,
      eventCount: events.length,
      eventsChecksum: "test",
      segmentChecksums: [],
      stopReason: null,
    },
    events,
  };
}

function makeRegisterEvent(seq, nodeId, parent) {
  return {
    seq,
    surfaceId: 1,
    epoch: 1,
    windowInstance: 1,
    spaceId: 1,
    source: "tsx_l1",
    evidence: "observed",
    timeKind: "monotonic",
    tUs: seq * 100,
    kind: "register_node",
    nodeId,
    generation: 1,
    parent,
    viewKind: "view",
    privacy: "mask_text",
    frame: [0, 0, 100, 20],
  };
}

test("V3-09: Topology parity — deep chains 128 valid vs 129 rejected", () => {
  const events128 = [];
  for (let i = 1; i <= 127; i += 1) {
    events128.push(makeRegisterEvent(i, i, i - 1));
  }
  const { report } = validateTrace(makeSyntheticTrace(events128));
  assert.equal(report.maxNodesSeen, 128);
  assert.equal(report.maxDepthSeen, 128);

  const events129 = [...events128, makeRegisterEvent(128, 128, 127)];
  assert.throws(
    () => validateTrace(makeSyntheticTrace(events129)),
    /Tree depth exceeded limit \(129 > 128\) at seq 128/
  );
});

test("V3-10: Topology parity — reparenting cycles and subtree depth checks", () => {
  // Cycle via update_node reparenting ancestor under descendant
  const cycleEvents = [
    makeRegisterEvent(1, 1, 0),
    makeRegisterEvent(2, 2, 1),
    makeRegisterEvent(3, 3, 2),
    {
      seq: 4,
      surfaceId: 1,
      epoch: 1,
      kind: "update_node",
      nodeId: 1,
      parent: 3,
    },
  ];
  assert.throws(
    () => validateTrace(makeSyntheticTrace(cycleEvents)),
    /Cycle detected involving node #1 on surface 1 at seq 4/
  );

  // Cycle via re-registering existing node under descendant
  const reregisterCycle = [
    makeRegisterEvent(1, 1, 0),
    makeRegisterEvent(2, 2, 1),
    makeRegisterEvent(3, 3, 2),
    makeRegisterEvent(4, 1, 3),
  ];
  assert.throws(
    () => validateTrace(makeSyntheticTrace(reregisterCycle)),
    /Cycle detected involving node #1 on surface 1 at seq 4/
  );

  // Subtree reparenting depth check: 0<-1<-...<-125 (125 is depth 126), plus 0<-200<-201<-202
  const baseEvents = [];
  let seq = 1;
  for (let i = 1; i <= 125; i += 1) {
    baseEvents.push(makeRegisterEvent(seq++, i, i - 1));
  }
  baseEvents.push(makeRegisterEvent(seq++, 200, 0));
  baseEvents.push(makeRegisterEvent(seq++, 201, 200));
  baseEvents.push(makeRegisterEvent(seq++, 202, 201));

  // Moving 200 under 124 (depth 125) puts 202 at depth 128 -> valid
  const okTrace = makeSyntheticTrace([
    ...baseEvents,
    { seq, surfaceId: 1, epoch: 1, kind: "update_node", nodeId: 200, parent: 124 },
  ]);
  const { report } = validateTrace(okTrace);
  assert.equal(report.maxDepthSeen, 128);

  // Moving 200 under 125 (depth 126) puts 202 at depth 129 -> rejected at exact seq
  const badTrace = makeSyntheticTrace([
    ...baseEvents,
    { seq, surfaceId: 1, epoch: 1, kind: "update_node", nodeId: 200, parent: 125 },
  ]);
  assert.throws(
    () => validateTrace(badTrace),
    new RegExp(`Tree depth exceeded limit \\(129 > 128\\) at seq ${seq}`)
  );
});

test("V3-11: Topology parity — unregister_node orphan promotion, trace_batch ops, and keyframe reset", () => {
  // 1. unregister_node orphan promotion
  const orphanEvents = [
    makeRegisterEvent(1, 1, 0),
    makeRegisterEvent(2, 2, 1),
    makeRegisterEvent(3, 3, 2),
    { seq: 4, surfaceId: 1, epoch: 1, kind: "unregister_node", nodeId: 1 },
  ];
  let seq = 5;
  let prev = 3;
  for (let nid = 10; nid <= 135; nid += 1) {
    orphanEvents.push(makeRegisterEvent(seq++, nid, prev));
    prev = nid;
  }
  const orphanReport = validateTrace(makeSyntheticTrace(orphanEvents)).report;
  assert.equal(orphanReport.maxDepthSeen, 128);
  assert.equal(orphanReport.maxNodesSeen, 129);

  orphanEvents.push(makeRegisterEvent(seq, 136, prev));
  assert.throws(
    () => validateTrace(makeSyntheticTrace(orphanEvents)),
    new RegExp(`Tree depth exceeded limit \\(129 > 128\\) at seq ${seq}`)
  );

  // 2. trace_batch create/insert/remove/delete sequence + cycle detection
  const batchOk = validateTrace(
    makeSyntheticTrace([
      {
        seq: 1,
        surfaceId: 1,
        epoch: 1,
        kind: "trace_batch",
        ops: [
          { op: "create", id: 1 },
          { op: "create", id: 2 },
          { op: "create", id: 3 },
          { op: "insert", parent: 0, child: 1 },
          { op: "insert", parent: 1, child: 2 },
          { op: "insert", parent: 2, child: 3 },
          { op: "delete", id: 1 },
          { op: "remove", id: 3 },
        ],
      },
    ])
  ).report;
  assert.equal(batchOk.maxNodesSeen, 4);
  assert.equal(batchOk.maxDepthSeen, 1);

  assert.throws(
    () =>
      validateTrace(
        makeSyntheticTrace([
          {
            seq: 1,
            surfaceId: 1,
            epoch: 1,
            kind: "trace_batch",
            ops: [
              { op: "create", id: 1 },
              { op: "create", id: 2 },
              { op: "insert", parent: 1, child: 2 },
              { op: "insert", parent: 2, child: 1 },
            ],
          },
        ])
      ),
    /Cycle detected involving node #\d+ on surface 1 at seq 1/
  );

  // 3. keyframe reset & cycle rejection
  const vp = { w: 390, h: 844, insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] }, scaleFactor: 1 };
  const kfReport = validateTrace(
    makeSyntheticTrace([
      makeRegisterEvent(1, 1, 0),
      {
        seq: 2,
        surfaceId: 1,
        epoch: 1,
        kind: "keyframe",
        state: {
          surfaceId: 1,
          viewport: vp,
          nodes: {
            "0": { parent: null, frame: [0, 0, 390, 844] },
            "10": { parent: 0, frame: [0, 0, 10, 10] },
            "11": { parent: 10, frame: [0, 0, 10, 10] },
            "12": { parent: 11, frame: [0, 0, 10, 10] },
            "13": { parent: 12, frame: [0, 0, 10, 10] },
          },
        },
      },
      makeRegisterEvent(3, 14, 13),
    ])
  ).report;
  assert.equal(kfReport.maxNodesSeen, 6);
  assert.equal(kfReport.maxDepthSeen, 6);

  assert.throws(
    () =>
      validateTrace(
        makeSyntheticTrace([
          {
            seq: 1,
            surfaceId: 1,
            epoch: 1,
            kind: "keyframe",
            state: {
              surfaceId: 1,
              viewport: vp,
              nodes: {
                "1": { parent: 2, frame: [0, 0, 10, 10] },
                "2": { parent: 1, frame: [0, 0, 10, 10] },
              },
            },
          },
        ])
      ),
    /Cycle detected involving node #\d+ on surface 1 at seq 1/
  );
});

test("V3-13: Topology parity — materializing a dangling parent revalidates depth and cycles", () => {
  const danglingBatch = {
    seq: 1,
    surfaceId: 1,
    epoch: 1,
    kind: "trace_batch",
    ops: [
      { op: "insert", parent: 99, child: 1 },
      { op: "insert", parent: 1, child: 2 },
    ],
  };

  // Before node 99 exists, dangling chain 2 -> 1 -> 99(missing) has depth 3.
  const danglingReport = validateTrace(makeSyntheticTrace([danglingBatch])).report;
  assert.equal(danglingReport.maxDepthSeen, 3);

  // Materializing node 99 under root must revalidate its pre-existing subtree:
  // root(0) <- 99 <- 1 <- 2 is depth 4, not the stale depth 3 left by the dangling walk.
  const materializedEvents = [
    danglingBatch,
    makeRegisterEvent(2, 99, 0),
  ];
  const materializedReport = validateTrace(makeSyntheticTrace(materializedEvents)).report;
  assert.equal(materializedReport.maxDepthSeen, 4);

  assert.throws(
    () =>
      validateTrace(makeSyntheticTrace(materializedEvents), null, {
        ...DEFAULT_IMPORT_LIMITS,
        maxTreeDepth: 3,
      }),
    /Tree depth exceeded limit \(4 > 3\) at seq 2/
  );

  // Registering the missing parent under its own descendant must be rejected as a cycle.
  assert.throws(
    () =>
      validateTrace(
        makeSyntheticTrace([
          danglingBatch,
          makeRegisterEvent(2, 99, 2),
        ])
      ),
    /Cycle detected involving node #99 on surface 1 at seq 2/
  );
});

test("V3-14: Topology parity — maxNodes is global for update, batch, and keyframe materialization", () => {
  const tightLimits = { ...DEFAULT_IMPORT_LIMITS, maxNodes: 3 };
  const updateEvents = [
    makeRegisterEvent(1, 1, 0),
    { seq: 2, surfaceId: 1, epoch: 1, kind: "update_node", nodeId: 2, parent: 1 },
    { seq: 3, surfaceId: 1, epoch: 1, kind: "update_node", nodeId: 3, parent: 2 },
  ];
  assert.throws(
    () => validateTrace(makeSyntheticTrace(updateEvents), null, tightLimits),
    /Node count exceeded limit \(4 > 3\) at seq 3/
  );

  const batchEvents = [
    {
      seq: 1,
      surfaceId: 1,
      epoch: 1,
      kind: "trace_batch",
      ops: [
        { op: "insert", parent: 0, child: 1 },
        { op: "insert", parent: 1, child: 2 },
        { op: "insert", parent: 2, child: 3 },
      ],
    },
  ];
  assert.throws(
    () => validateTrace(makeSyntheticTrace(batchEvents), null, tightLimits),
    /Node count exceeded limit \(4 > 3\) at seq 1/
  );

  const vp = { w: 390, h: 844, insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] }, scaleFactor: 1 };
  const keyframe = {
    seq: 1,
    surfaceId: 1,
    epoch: 1,
    kind: "keyframe",
    state: {
      surfaceId: 1,
      viewport: vp,
      nodes: {
        "0": { parent: null, frame: [0, 0, 390, 844] },
        "10": { parent: 0, frame: [0, 0, 10, 10] },
      },
    },
  };
  const multiSurfaceTrace = makeSyntheticTrace([keyframe]);
  multiSurfaceTrace.surfaces["2"] = {
    surfaceId: 2,
    windowInstance: 2,
    spaceId: 2,
    root: 0,
    kind: "main_window",
    labelCode: "secondary",
    viewport: vp,
  };

  const keyframeReport = validateTrace(multiSurfaceTrace).report;
  assert.equal(keyframeReport.maxNodesSeen, 3);
  assert.throws(
    () => validateTrace(multiSurfaceTrace, null, { ...DEFAULT_IMPORT_LIMITS, maxNodes: 2 }),
    /Node count exceeded limit \(3 > 2\) at seq 1/
  );
});

test("V3-12: Performance regression — 3,000 sequential register_node events complete within linear budget", () => {
  const n = 3000;
  const depthCap = 64;
  const events = [];
  for (let i = 1; i <= n; i += 1) {
    const parent = i === 1 || i % depthCap === 1 ? 0 : i - 1;
    events.push(makeRegisterEvent(i, i, parent));
  }
  const trace = makeSyntheticTrace(events);

  const t0 = performance.now();
  const { report } = validateTrace(trace);
  const elapsedMs = performance.now() - t0;

  assert.equal(report.maxNodesSeen, 3001);
  assert.equal(report.maxDepthSeen, 65);
  assert.ok(
    elapsedMs < 500,
    `3,000 register_node validation exceeded linear budget: ${elapsedMs.toFixed(2)}ms`
  );
});

function referenceActiveMarks(engine, targetIdx) {
  if (engine.events.length === 0 || targetIdx < 0) return [];
  const clampedIdx = Math.max(0, Math.min(targetIdx, engine.events.length - 1));
  const out = [];
  for (let i = 0; i <= clampedIdx; i += 1) {
    const e = engine.events[i];
    if (e.kind === "mark") {
      const dictEntry = engine.markDict.get(`${e.namespace}:${e.code}`);
      out.push({
        idx: i,
        seq: e.seq,
        tUs: engine.eventDisplayUs[i],
        surfaceId: e.surfaceId ?? 1,
        namespace: e.namespace,
        code: e.code,
        request: e.request ?? null,
        label: dictEntry?.label ?? `${e.namespace}.${e.code}`,
      });
    }
  }
  return out;
}

function makeSyntheticMarksTrace({ surfaceIds = [1], markDictionary = [], events = [] }) {
  const surfaces = {};
  for (const sid of surfaceIds) {
    surfaces[sid] = {
      surfaceId: sid,
      labelCode: sid === 1 ? "main" : `surface-${sid}`,
      viewport: { w: 390, h: 844, insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] }, scaleFactor: 1 },
    };
  }
  return {
    major: 3,
    surfaces,
    markDictionary,
    events,
    integrity: {
      eventCount: events.length,
      segmentChecksums: [],
    },
  };
}

test("V3-15: Pre-indexed activeMarks binary search matches linear scan across edge cases and multi-surface traces", () => {
  // 1. Empty trace
  const emptyEngine = new ReplayEngine(makeSyntheticMarksTrace({ surfaceIds: [1], events: [] }));
  assert.deepEqual(emptyEngine.stateAtIndex(-1, 1).activeMarks, []);
  assert.deepEqual(emptyEngine.stateAtIndex(0, 1).activeMarks, []);

  // 2. Trace without any mark events
  const noMarkEngine = new ReplayEngine(
    makeSyntheticMarksTrace({
      surfaceIds: [1],
      events: [
        { seq: 1, surfaceId: 1, tUs: 100, kind: "register_node", nodeId: 1, role: "Root" },
        { seq: 2, surfaceId: 1, tUs: 200, kind: "update_node", nodeId: 1 },
      ],
    })
  );
  assert.deepEqual(noMarkEngine.stateAtIndex(0, 1).activeMarks, []);
  assert.deepEqual(noMarkEngine.stateAtIndex(1, 1).activeMarks, []);

  // 3. Multi-surface synthetic trace with markDict hits, fallbacks, omitted surfaceId/request
  const syntheticEngine = new ReplayEngine(
    makeSyntheticMarksTrace({
      surfaceIds: [1, 2],
      markDictionary: [
        { namespace: "ux", code: "bookmark", label: "Custom Bookmark Label" },
        { namespace: "net", code: "req_start", label: "Request Started" },
      ],
      events: [
        { seq: 1, surfaceId: 1, tUs: 1000, kind: "register_node", nodeId: 1, role: "Root" },
        { seq: 2, surfaceId: 1, tUs: 2000, kind: "mark", namespace: "ux", code: "bookmark", request: "req-1" },
        { seq: 3, surfaceId: 2, tUs: 3000, kind: "register_node", nodeId: 1, role: "Root" },
        { seq: 4, tUs: 4000, kind: "mark", namespace: "app", code: "unlisted_step" },
        { seq: 5, surfaceId: 1, tUs: 5000, kind: "update_node", nodeId: 1 },
        { seq: 6, surfaceId: 2, tUs: 6000, kind: "mark", namespace: "net", code: "req_start", request: "req-2" },
        { seq: 7, surfaceId: 2, tUs: 7000, kind: "update_node", nodeId: 1 },
      ],
    })
  );

  const probeIndices = [-5, -1, 0, 1, 2, 3, 4, 5, 6, 7, 100];
  for (const sid of [1, 2]) {
    for (const targetIdx of probeIndices) {
      const snap = syntheticEngine.stateAtIndex(targetIdx, sid);
      assert.deepEqual(
        snap.activeMarks,
        referenceActiveMarks(syntheticEngine, targetIdx),
        `activeMarks mismatch at targetIdx=${targetIdx}, surfaceId=${sid}`
      );
    }
  }

  // Verify specific field semantics
  assert.deepEqual(syntheticEngine.stateAtIndex(0, 1).activeMarks, []);
  const atLast = syntheticEngine.stateAtIndex(6, 1).activeMarks;
  assert.equal(atLast.length, 3);
  assert.equal(atLast[0].label, "Custom Bookmark Label");
  assert.equal(atLast[0].request, "req-1");
  assert.equal(atLast[1].surfaceId, 1);
  assert.equal(atLast[1].request, null);
  assert.equal(atLast[1].label, "app.unlisted_step");
  assert.equal(atLast[2].surfaceId, 2);
  assert.equal(atLast[2].label, "Request Started");

  // Verify immutability of frozen entries and array shallow copy isolation
  for (const mark of atLast) {
    assert.equal(Object.isFrozen(mark), true, "Pre-indexed mark entries must be frozen");
  }
  const snapA = syntheticEngine.stateAtIndex(6, 1);
  const snapB = syntheticEngine.stateAtIndex(6, 1);
  assert.notEqual(snapA.activeMarks, snapB.activeMarks);
  snapA.activeMarks.pop();
  assert.equal(snapB.activeMarks.length, 3);
  assert.equal(syntheticEngine.stateAtIndex(6, 1).activeMarks.length, 3);

  // 4. Real demo trace verification across all mark boundaries
  const { trace, byteLength } = loadDemoTrace();
  const demoEngine = new ReplayEngine(trace, byteLength);
  const demoProbes = new Set([-1, 0, demoEngine.defaultStartIndex(), demoEngine.events.length - 1, demoEngine.events.length + 5]);
  for (const m of demoEngine.marks) {
    demoProbes.add(m.idx - 1);
    demoProbes.add(m.idx);
    demoProbes.add(m.idx + 1);
  }
  for (const idx of demoProbes) {
    const snap = demoEngine.stateAtIndex(idx, 1);
    assert.deepEqual(
      snap.activeMarks,
      referenceActiveMarks(demoEngine, idx),
      `demo trace activeMarks mismatch at idx=${idx}`
    );
  }
});

test("V3-16: stateAtIndex activeMarks lookup scales sub-linearly on large traces", () => {
  const totalEvents = 80_000;
  const keyframeInterval = 200;
  const markInterval = 1_000;
  const events = new Array(totalEvents);

  for (let i = 0; i < totalEvents; i += 1) {
    if (i % keyframeInterval === 0) {
      events[i] = {
        seq: i + 1,
        surfaceId: 1,
        epoch: 1,
        tUs: i * 100,
        kind: "keyframe",
        state: {
          surfaceId: 1,
          root: 1,
          epoch: 1,
          viewport: { w: 390, h: 844, insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] }, scaleFactor: 1 },
          treeOrder: [1],
          nodes: { 1: { id: 1, role: "Root", frame: [0, 0, 390, 844] } },
        },
      };
    } else if (i % markInterval === 500) {
      events[i] = {
        seq: i + 1,
        surfaceId: 1,
        epoch: 1,
        tUs: i * 100,
        kind: "mark",
        namespace: "perf",
        code: "checkpoint",
        request: `req-${i}`,
      };
    } else {
      events[i] = {
        seq: i + 1,
        surfaceId: 1,
        epoch: 1,
        tUs: i * 100,
        kind: "update_node",
        nodeId: 1,
      };
    }
  }

  const engine = new ReplayEngine(
    makeSyntheticMarksTrace({
      surfaceIds: [1],
      markDictionary: [{ namespace: "perf", code: "checkpoint", label: "Perf Checkpoint" }],
      events,
    })
  );

  // Both probes sit 5 events past their nearest keyframe.
  const nearStartIdx = keyframeInterval + 5;
  const nearEndIdx = totalEvents - keyframeInterval + 5;

  const startSnap = engine.stateAtIndex(nearStartIdx, 1);
  const endSnap = engine.stateAtIndex(nearEndIdx, 1);
  assert.equal(startSnap.activeMarks.length, 0);
  assert.equal(endSnap.activeMarks.length, totalEvents / markInterval);

  // Warmup JIT
  for (let i = 0; i < 30; i += 1) {
    engine.stateAtIndex(nearStartIdx, 1);
    engine.stateAtIndex(nearEndIdx, 1);
  }

  const iters = 300;
  const tStart0 = performance.now();
  for (let i = 0; i < iters; i += 1) {
    engine.stateAtIndex(nearStartIdx, 1);
  }
  const startUsPerCall = ((performance.now() - tStart0) * 1000) / iters;

  const tEnd0 = performance.now();
  for (let i = 0; i < iters; i += 1) {
    engine.stateAtIndex(nearEndIdx, 1);
  }
  const endUsPerCall = ((performance.now() - tEnd0) * 1000) / iters;
  const ratio = endUsPerCall / Math.max(startUsPerCall, 1);

  console.log(
    `[V3 Large Trace Seek] N=${totalEvents} | start=${startUsPerCall.toFixed(2)}us end=${endUsPerCall.toFixed(2)}us ratio=${ratio.toFixed(2)}x`
  );

  assert.ok(
    endUsPerCall < 500,
    `Expected near-end stateAtIndex < 500us on ${totalEvents} events, got ${endUsPerCall.toFixed(2)}us`
  );
  assert.ok(
    ratio < 20,
    `Expected near-end/near-start ratio < 20x (no O(N) scan), got ${ratio.toFixed(2)}x (${endUsPerCall.toFixed(2)}us vs ${startUsPerCall.toFixed(2)}us)`
  );
});
