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
  computeLayout,
  validateTrace,
} from "../src/engine.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "../..");
const demoPath = path.join(rootDir, "demo.nshrec.json");

function loadDemoTrace() {
  const raw = fs.readFileSync(demoPath, "utf8");
  return { raw, trace: JSON.parse(raw), byteLength: Buffer.byteLength(raw) };
}

function normalizeMirror(mirror) {
  return {
    root: mirror.root,
    epoch: mirror.epoch,
    viewport: mirror.viewport,
    treeOrder: mirror.treeOrder,
    unappliedBatches: mirror.unappliedBatches,
    appliedBatches: mirror.appliedBatches,
    corrupted: mirror.corrupted,
    nodes: [...mirror.nodes.entries()].sort((a, b) => a[0] - b[0]),
  };
}

test("A01: concurrent Agent requests #1 and #2 stay isolated (#2 finishes before #1)", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);

  const req1 = engine.requestThreads.get(1) || [];
  const req2 = engine.requestThreads.get(2) || [];
  assert.ok(req1.length >= 4, "request #1 has send/request_start/first_output/finish");
  assert.ok(req2.length >= 4, "request #2 has send/request_start/first_output/finish");

  const r1Start = req1.find((m) => m.code === "request_start");
  const r2Start = req2.find((m) => m.code === "request_start");
  const r2First = req2.find((m) => m.code === "first_output");
  const r2Finish = req2.find((m) => m.code === "finish");
  const r1First = req1.find((m) => m.code === "first_output");
  assert.ok(r1Start.tUs < r2Start.tUs);
  assert.ok(r2First.tUs < r2Finish.tUs);
  assert.ok(r2Finish.tUs < r1First.tUs, "request #2 returns before request #1 without cross-talk");
});

test("A02: forward and reverse seek across node deletion produce identical mirror state", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);

  const deleteIdx = trace.events.findIndex(
    (e) => e.kind === "commit" && e.ops.some((op) => op.op === "delete" && op.id === 80)
  );
  assert.ok(deleteIdx > 0, "demo contains deletion of ephemeral toast #80");

  const beforeForward = normalizeMirror(engine.forwardStateAtIndex(deleteIdx - 1));
  const afterForward = normalizeMirror(engine.forwardStateAtIndex(deleteIdx));
  assert.ok(beforeForward.nodes.some(([id]) => id === 80));
  assert.ok(!afterForward.nodes.some(([id]) => id === 80));

  // Jump past delete, seek back before delete, then forward again
  engine.stateAtIndex(trace.events.length - 1);
  const backSnap = normalizeMirror(engine.stateAtIndex(deleteIdx - 1).mirror);
  const forwardAgain = normalizeMirror(engine.stateAtIndex(deleteIdx).mirror);
  assert.deepEqual(backSnap, beforeForward);
  assert.deepEqual(forwardAgain, afterForward);
});

test("A04: canary secret zero leakage across trace JSON, decoded mirror, and diagnostic summary", () => {
  const CANARY = "CANARY_SUPER_LOOI_PRIVATE_KEY_90210";
  const { raw, trace, byteLength } = loadDemoTrace();
  assert.ok(!raw.includes(CANARY), "raw file must not contain canary secret");

  const engine = new ReplayEngine(trace, byteLength);
  for (let i = 0; i < trace.events.length; i += 1) {
    const snap = engine.stateAtIndex(i);
    const summary = buildDiagnosticSummary(engine, snap);
    assert.ok(!summary.includes(CANARY), `summary at idx ${i} leaked secret`);
    const mirrorJson = JSON.stringify(normalizeMirror(snap.mirror));
    assert.ok(!mirrorJson.includes(CANARY), `mirror at idx ${i} leaked secret`);
  }

  // Verify sensitive MaskSubtree tap was redacted (no fine coord 118.4, 212.9; inner node 41 stripped)
  const maskedTap = trace.events.find((e) => e.kind === "tap" && e.masked === true);
  assert.ok(maskedTap, "sensitive subtree tap must be marked masked");
  assert.equal(maskedTap.target, 40, "sensitive tap target must collapse to outer container #40");
  assert.notEqual(maskedTap.x, 118.4);
});

test("A05: rejects truncated, wrong major version, cyclic, and out-of-bounds traces; halts on gap", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);

  // Gap present in main demo; after gap, mirror must be corrupted and never silently recover
  assert.ok(engine.gapRanges.length >= 1);
  const gapIdx = engine.gapRanges[0].startIdx;
  const beforeGap = engine.stateAtIndex(gapIdx - 1);
  const atGap = engine.stateAtIndex(gapIdx);
  const afterGap = engine.stateAtIndex(trace.events.length - 1);
  assert.equal(beforeGap.mirror.corrupted, false);
  assert.equal(atGap.mirror.corrupted, true);
  assert.equal(afterGap.mirror.corrupted, true);

  // Truncated event array rejected
  const truncated = structuredClone(trace);
  truncated.events.pop();
  assert.throws(() => validateTrace(truncated), /truncated/i);

  // Unsupported major version rejected
  const wrongVer = structuredClone(trace);
  wrongVer.major = 99;
  assert.throws(() => validateTrace(wrongVer), /Unsupported protocol major version/);

  // Self-cycle rejected
  const cyclic = structuredClone(trace);
  cyclic.events = [
    {
      seq: 1,
      tUs: 0,
      surface: 1,
      epoch: 1,
      kind: "commit",
      batch: 1,
      skipped: 0,
      ops: [
        { op: "create", id: 2, kind: "view", privacy: "mask_text", gen: 1 },
        { op: "insert", parent: 2, child: 2 },
      ],
    },
  ];
  cyclic.integrity.eventCount = 1;
  cyclic.integrity.segmentChecksums = [];
  assert.throws(() => validateTrace(cyclic), /Cycle/i);

  // Out-of-bounds coord rejected
  const oob = structuredClone(trace);
  oob.events = [
    {
      seq: 1,
      tUs: 0,
      surface: 1,
      epoch: 1,
      kind: "tap",
      x: 9999999,
      y: 10,
      masked: false,
    },
  ];
  oob.integrity.eventCount = 1;
  oob.integrity.segmentChecksums = [];
  assert.throws(() => validateTrace(oob), /Out-of-bounds/i);

  // Oversized file rejected
  assert.throws(
    () => validateTrace(trace, DEFAULT_IMPORT_LIMITS.maxFileBytes + 1),
    /exceeds size limit/i
  );
});

test("A06: 100 deterministic random seeks match forward playback 100% and report latency p95", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);

  // Deterministic LCG PRNG so 100 random seeks are reproducible across runs
  let seed = 0x12345678;
  const nextRand = () => {
    seed = (Math.imul(1664525, seed) + 1013904223) >>> 0;
    return seed / 0x100000000;
  };

  const latenciesMs = [];
  for (let i = 0; i < 100; i += 1) {
    const targetIdx = Math.floor(nextRand() * trace.events.length);
    const t0 = performance.now();
    const seekSnap = engine.stateAtIndex(targetIdx);
    const layout = computeLayout(seekSnap);
    const t1 = performance.now();
    latenciesMs.push(t1 - t0);

    const forwardTruth = engine.forwardStateAtIndex(targetIdx);
    assert.deepEqual(
      normalizeMirror(seekSnap.mirror),
      normalizeMirror(forwardTruth),
      `Random seek #${i} (idx=${targetIdx}) diverged from forward playback!`
    );
    assert.ok(layout.items.length >= 1);
  }

  latenciesMs.sort((a, b) => a - b);
  const p50 = latenciesMs[Math.floor(latenciesMs.length * 0.5)];
  const p95 = latenciesMs[Math.floor(latenciesMs.length * 0.95)];
  const max = latenciesMs[latenciesMs.length - 1];
  console.log(
    `[A06 100x Random Seek] 100/100 exact match | p50=${p50.toFixed(3)}ms p95=${p95.toFixed(3)}ms max=${max.toFixed(3)}ms`
  );
  assert.ok(p95 < 100, `Seek p95 (${p95.toFixed(2)}ms) must be under 100ms budget`);
});

test("Keyboard inset offscreen reply and unapplied batch states are accurately detected", () => {
  const { trace, byteLength } = loadDemoTrace();
  const engine = new ReplayEngine(trace, byteLength);

  // Default start index should land on the first QA bookmark (5.10s)
  const bmIdx = engine.defaultStartIndex();
  const bmSnap = engine.stateAtIndex(bmIdx);
  assert.equal(bmSnap.recentEvent.kind, "mark");
  assert.equal(bmSnap.recentEvent.code, "bookmark");

  // At bookmark, keyboard inset is 302 pt and reply card #70 is clipped/offscreen!
  const bmLayout = computeLayout(bmSnap);
  assert.equal(bmLayout.keyboardInsetBottom, 302);
  const card70 = bmLayout.byId.get(70);
  assert.ok(card70, "reply card #70 exists at bookmark");
  assert.ok(
    card70.visibility === "clipped_by_ancestor" || card70.visibility === "occluded_by_keyboard",
    `expected card #70 offscreen at bookmark, got ${card70.visibility}`
  );

  // Unapplied batch commit #85 exists right before gap
  const unappliedIdx = trace.events.findIndex(
    (e) => e.kind === "commit" && e.ops.some((op) => op.op === "create" && op.id === 85)
  );
  assert.ok(unappliedIdx > 0);
  const unappliedSnap = engine.stateAtIndex(unappliedIdx);
  assert.equal(unappliedSnap.evidence.committed, true);
  assert.equal(unappliedSnap.evidence.applied, false);
  assert.ok(unappliedSnap.evidence.unappliedCount >= 1);
});
