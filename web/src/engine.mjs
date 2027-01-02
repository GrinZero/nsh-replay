// Pure offline replay engine for nsh-replay v0.0.3 (binary container format_version = 3, with read-only legacy v2 compatibility
// and L3 `nsh test --trace` first-layer redacting import).
// Shared by the standalone browser player and Node.js acceptance test suite.

export const PROJECT_VERSION = "0.0.3";
export const PROTOCOL_MAJOR = 3;
export const LEGACY_V2_MAJOR = 2;

export const DEFAULT_IMPORT_LIMITS = Object.freeze({
  maxFileBytes: 32 * 1024 * 1024,
  maxNodes: 20_000,
  maxTreeDepth: 128,
  maxCoordAbs: 100_000,
});

const COLOR_RE = /^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/;

export function isValidColor(str) {
  return typeof str === "string" && COLOR_RE.test(str);
}

export function effectiveBottomInset(insets) {
  const safe = insets?.safeArea?.[2] ?? 0;
  const kb = insets?.keyboard?.[2] ?? 0;
  return Math.max(Number.isFinite(safe) ? safe : 0, Number.isFinite(kb) ? kb : 0);
}

function checkCoord(val, limit, seq) {
  if (typeof val !== "number" || !Number.isFinite(val) || Math.abs(val) > limit) {
    throw new Error(`Out-of-bounds or non-finite coordinate (${val}) at seq ${seq}`);
  }
}

function checkViewport(vp, limit, seq) {
  if (!vp || typeof vp !== "object") {
    throw new Error(`Malformed viewport at seq ${seq}`);
  }
  checkCoord(vp.w, limit, seq);
  checkCoord(vp.h, limit, seq);
  const safeArea = vp.insets?.safeArea || [0, 0, 0, 0];
  const keyboard = vp.insets?.keyboard || [0, 0, 0, 0];
  if (!Array.isArray(safeArea) || safeArea.length !== 4 || !Array.isArray(keyboard) || keyboard.length !== 4) {
    throw new Error(`Malformed viewport insets at seq ${seq}`);
  }
  for (const v of safeArea) checkCoord(v, limit, seq);
  for (const v of keyboard) checkCoord(v, limit, seq);
}

class SurfaceTopology {
  constructor(epoch, root) {
    this.epoch = epoch;
    this.root = root;
    this.parents = new Map([[root, null]]);
    this.children = new Map();
    this.depths = new Map([[root, 1]]);
  }

  get size() {
    return this.parents.size;
  }

  containsNode(id) {
    return this.parents.has(id);
  }

  resetForEpoch(epoch) {
    this.epoch = epoch;
    this.parents.clear();
    this.children.clear();
    this.depths.clear();
    this.parents.set(this.root, null);
    this.depths.set(this.root, 1);
  }

  unlinkChild(parent, child) {
    const kids = this.children.get(parent);
    if (kids) {
      kids.delete(child);
      if (kids.size === 0) this.children.delete(parent);
    }
  }

  linkChild(parent, child) {
    let kids = this.children.get(parent);
    if (!kids) {
      kids = new Set();
      this.children.set(parent, kids);
    }
    kids.add(child);
  }

  attachOrReparent(surfaceId, nodeId, newParent, maxDepth, seq) {
    const hadNode = this.parents.has(nodeId);
    const oldParent = hadNode ? (this.parents.get(nodeId) ?? null) : null;
    const hasPreexistingChildren = this.children.has(nodeId);

    if (!hadNode && !hasPreexistingChildren) {
      // Fast path: genuinely new leaf node insertion in O(1).
      const depth = newParent == null ? 1 : (this.depths.get(newParent) ?? 1) + 1;
      if (depth > maxDepth) {
        throw new Error(`Tree depth exceeded limit (${depth} > ${maxDepth}) at seq ${seq}`);
      }
      this.parents.set(nodeId, newParent);
      this.depths.set(nodeId, depth);
      if (newParent != null) this.linkChild(newParent, nodeId);
      return { depth, delta: 1 };
    }

    if (hadNode && oldParent === newParent) {
      return { depth: this.depths.get(nodeId) ?? 1, delta: 0 };
    }

    // Reparenting an existing node — or materializing a previously dangling parent —
    // can create a cycle through nodes that already reference nodeId as their parent.
    // Walk ancestors of newParent in O(D) before mutating the topology.
    if (newParent != null) {
      let cursor = newParent;
      let steps = 0;
      while (cursor != null) {
        if (cursor === nodeId) {
          throw new Error(`Cycle detected involving node #${nodeId} on surface ${surfaceId} at seq ${seq}`);
        }
        steps += 1;
        if (steps > maxDepth) break;
        cursor = this.parents.get(cursor) ?? null;
      }
    }

    const newDepth = newParent == null ? 1 : (this.depths.get(newParent) ?? 1) + 1;
    if (newDepth > maxDepth) {
      throw new Error(`Tree depth exceeded limit (${newDepth} > ${maxDepth}) at seq ${seq}`);
    }

    if (hadNode && oldParent != null) this.unlinkChild(oldParent, nodeId);
    if (newParent != null) this.linkChild(newParent, nodeId);
    this.parents.set(nodeId, newParent);
    this.depths.set(nodeId, newDepth);

    let deepest = newDepth;
    if (this.children.has(nodeId)) {
      const stack = [[nodeId, newDepth]];
      while (stack.length > 0) {
        const [curr, currDepth] = stack.pop();
        const kids = this.children.get(curr);
        if (!kids) continue;
        const childDepth = currDepth + 1;
        for (const kid of kids) {
          if (childDepth > maxDepth) {
            throw new Error(`Tree depth exceeded limit (${childDepth} > ${maxDepth}) at seq ${seq}`);
          }
          this.depths.set(kid, childDepth);
          if (childDepth > deepest) deepest = childDepth;
          if (this.children.has(kid)) stack.push([kid, childDepth]);
        }
      }
    }

    return { depth: deepest, delta: hadNode ? 0 : 1 };
  }

  removeNode(nodeId) {
    const existed = this.parents.has(nodeId);
    if (existed) {
      const oldParent = this.parents.get(nodeId) ?? null;
      this.parents.delete(nodeId);
      this.depths.delete(nodeId);
      if (oldParent != null) this.unlinkChild(oldParent, nodeId);
    }

    const orphans = this.children.get(nodeId);
    if (orphans) {
      this.children.delete(nodeId);
      const stack = [];
      for (const child of orphans) {
        if (this.parents.has(child)) {
          this.parents.set(child, null);
          this.depths.set(child, 1);
          if (this.children.has(child)) stack.push([child, 1]);
        }
      }
      while (stack.length > 0) {
        const [curr, currDepth] = stack.pop();
        const kids = this.children.get(curr);
        if (!kids) continue;
        const childDepth = currDepth + 1;
        for (const kid of kids) {
          this.depths.set(kid, childDepth);
          if (this.children.has(kid)) stack.push([kid, childDepth]);
        }
      }
    }

    return existed;
  }

  setParentUnchecked(child, newParent) {
    if (this.parents.has(child)) {
      const oldParent = this.parents.get(child) ?? null;
      if (oldParent !== newParent) {
        if (oldParent != null) this.unlinkChild(oldParent, child);
        if (newParent != null) this.linkChild(newParent, child);
        this.parents.set(child, newParent);
      }
      return 0;
    }
    this.parents.set(child, newParent);
    if (newParent != null) this.linkChild(newParent, child);
    return 1;
  }

  detachUnchecked(id) {
    if (!this.parents.has(id)) return;
    const oldParent = this.parents.get(id) ?? null;
    if (oldParent != null) {
      this.unlinkChild(oldParent, id);
      this.parents.set(id, null);
    }
  }

  deleteUnchecked(id) {
    const existed = this.parents.has(id);
    if (existed) {
      const oldParent = this.parents.get(id) ?? null;
      this.parents.delete(id);
      this.depths.delete(id);
      if (oldParent != null) this.unlinkChild(oldParent, id);
    }
    const orphans = this.children.get(id);
    if (orphans) {
      this.children.delete(id);
      for (const child of orphans) {
        if (this.parents.has(child)) this.parents.set(child, null);
      }
    }
    return existed;
  }

  clearForKeyframe() {
    this.parents.clear();
    this.children.clear();
    this.depths.clear();
  }

  rebuildAndValidateDepths(surfaceId, maxDepth, seq) {
    this.depths.clear();
    const path = [];
    let deepest = 0;

    for (const startId of this.parents.keys()) {
      if (this.depths.has(startId)) continue;
      path.length = 0;
      let cursor = startId;
      let baseDepth = 0;

      while (cursor != null) {
        const state = this.depths.get(cursor);
        if (state !== undefined) {
          if (state === 0) {
            throw new Error(`Cycle detected involving node #${cursor} on surface ${surfaceId} at seq ${seq}`);
          }
          baseDepth = state;
          break;
        }
        if (this.parents.has(cursor)) {
          this.depths.set(cursor, 0);
          path.push(cursor);
          cursor = this.parents.get(cursor) ?? null;
        } else {
          // Dangling parent reference terminates after counting 1 hop.
          baseDepth = 1;
          break;
        }
      }

      for (let idx = path.length - 1; idx >= 0; idx -= 1) {
        baseDepth += 1;
        if (baseDepth > maxDepth) {
          throw new Error(`Tree depth exceeded limit (${baseDepth} > ${maxDepth}) at seq ${seq}`);
        }
        this.depths.set(path[idx], baseDepth);
        if (baseDepth > deepest) deepest = baseDepth;
      }
    }

    return deepest;
  }
}

function legacyInsetToV3(raw = [0, 0, 0, 0]) {
  const bottom = Number.isFinite(raw[2]) ? raw[2] : 0;
  const safeBottom = bottom > 44 ? Math.min(34, bottom) : bottom;
  const kbBottom = bottom > 44 ? bottom : 0;
  return {
    safeArea: [raw[0] ?? 0, raw[1] ?? 0, safeBottom, raw[3] ?? 0],
    keyboard: [0, 0, kbBottom, 0],
  };
}

/**
 * Safely upgrades a legacy Protocol v2.0 trace object into a read-only Protocol v3.0 trace object.
 * - Verifies v2 event count and coordinate bounds first.
 * - Strips ALL legacy input character lengths (`charLen` omitted) and masked text lengths.
 * - Marks `legacyV2Converted: true`, `source: "legacy_v2"`, `evidence: "legacy_v2"`.
 */
export function upgradeV2ToV3(v2, limits = DEFAULT_IMPORT_LIMITS) {
  if (!v2 || typeof v2 !== "object" || v2.major !== LEGACY_V2_MAJOR) {
    throw new Error(`Invalid legacy v2 trace (major=${v2?.major})`);
  }
  if (!Array.isArray(v2.events) || !v2.integrity || v2.integrity.eventCount !== v2.events.length) {
    throw new Error(
      `Trace truncated: header reports ${v2.integrity?.eventCount} events, found ${v2.events?.length}`
    );
  }
  if (!v2.viewport || !Array.isArray(v2.viewport.inset) || v2.viewport.inset.length !== 4) {
    throw new Error("Invalid v2 trace: malformed viewport header");
  }
  checkCoord(v2.viewport.w, limits.maxCoordAbs, 0);
  checkCoord(v2.viewport.h, limits.maxCoordAbs, 0);
  for (const ins of v2.viewport.inset) checkCoord(ins, limits.maxCoordAbs, 0);

  const surfaceId = v2.surfaceId ?? 1;
  const root = v2.root ?? 0;
  const initialVp = {
    w: v2.viewport.w,
    h: v2.viewport.h,
    insets: legacyInsetToV3(v2.viewport.inset),
    scaleFactor: 1,
  };

  const eventsV3 = [];
  let seq = 0;
  let batchOrdinal = 0;
  let gapCount = 0;

  for (const ev of v2.events) {
    const mkBase = (nextSeq) => ({
      seq: nextSeq,
      surfaceId: ev.surface ?? surfaceId,
      epoch: Math.max(1, ev.epoch ?? 1),
      windowInstance: 1,
      spaceId: 1,
      source: "legacy_v2",
      evidence: "legacy_v2",
      timeKind: "monotonic",
      tUs: ev.tUs ?? 0,
    });

    if (ev.kind === "commit") {
      const ops = [];
      for (const op of ev.ops || []) {
        switch (op.op) {
          case "create":
            ops.push({
              op: "create",
              id: op.id,
              kind: op.kind,
              privacy: op.privacy,
              gen: op.gen ?? 1,
            });
            break;
          case "insert":
            ops.push({
              op: "insert",
              parent: op.parent,
              child: op.child,
              ...(op.before != null ? { before: op.before } : {}),
            });
            break;
          case "remove":
            ops.push({ op: "remove", id: op.id });
            break;
          case "delete":
            ops.push({ op: "delete", id: op.id });
            break;
          case "frame":
            ops.push({ op: "frame", id: op.id, x: op.x, y: op.y, w: op.w, h: op.h });
            break;
          case "style":
            ops.push({
              op: "style",
              id: op.id,
              bg: op.bg ?? null,
              radius: op.radius ?? 0,
              opacity: op.opacity ?? 1,
              overflow_hidden: Boolean(op.overflow_hidden ?? op.overflowHidden),
              hidden: Boolean(op.hidden),
              border_color: op.border_color ?? op.borderColor ?? null,
              border_width: op.border_width ?? op.borderWidth ?? 0,
            });
            break;
          case "text":
            // Strip legacy char_len and masked character count!
            ops.push({
              op: "text",
              id: op.id,
              display: op.masked ? "[MASKED]" : op.display,
              masked: Boolean(op.masked),
              ...(op.style ? { style: op.style } : {}),
            });
            break;
          case "input":
            // Strip legacy `len` completely on read-only upgrade!
            ops.push({
              op: "input",
              id: op.id,
              redacted: true,
              secure: Boolean(op.secure),
              ime_composing: Boolean(op.composing),
            });
            break;
          case "scroll_content":
            ops.push({ op: "scroll_content", id: op.id, w: op.w, h: op.h });
            break;
          case "modal":
            ops.push({
              op: "modal",
              id: op.id,
              presented: Boolean(op.presented),
              animation: op.animation || "",
              presentation: op.presentation || "",
            });
            break;
          case "placeholder":
            ops.push({
              op: "placeholder",
              id: op.id,
              control: op.control || "unknown",
              reason: op.reason || "",
            });
            break;
          case "tree_order":
            ops.push({ op: "tree_order", order: Array.isArray(op.order) ? [...op.order] : [] });
            break;
          default:
            break;
        }
      }
      batchOrdinal += 1;
      seq += 1;
      eventsV3.push({
        ...mkBase(seq),
        kind: "trace_batch",
        step_verb: "legacy_commit",
        batch_ordinal: batchOrdinal,
        ops,
        skipped: ev.skipped ?? 0,
      });
    } else if (ev.kind === "tap") {
      seq += 1;
      eventsV3.push({
        ...mkBase(seq),
        kind: "touch",
        phase: "start",
        pointer_id: 1,
        x: ev.x,
        y: ev.y,
        ...(ev.target != null ? { target: { nodeId: ev.target, generation: 0 } } : {}),
        target_resolution: ev.masked ? "masked_container" : "unknown",
        masked: Boolean(ev.masked),
      });
    } else if (ev.kind === "pointer") {
      seq += 1;
      eventsV3.push({
        ...mkBase(seq),
        kind: "pointer",
        phase: ev.phase,
        x: ev.x,
        y: ev.y,
        ...(ev.target != null ? { target: { nodeId: ev.target, generation: 0 } } : {}),
        masked: Boolean(ev.masked),
      });
    } else if (ev.kind === "scroll") {
      seq += 1;
      eventsV3.push({
        ...mkBase(seq),
        kind: "scroll",
        node_id: ev.id,
        generation: 0,
        offset: [ev.x, ev.y],
        zoom_scale: 1,
        final: Boolean(ev.final),
      });
    } else if (ev.kind === "viewport") {
      seq += 1;
      eventsV3.push({
        ...mkBase(seq),
        kind: "viewport_insets",
        viewport: {
          w: ev.w,
          h: ev.h,
          insets: legacyInsetToV3(ev.inset),
          scaleFactor: 1,
        },
      });
    } else if (ev.kind === "mark") {
      seq += 1;
      eventsV3.push({
        ...mkBase(seq),
        kind: "mark",
        namespace: ev.namespace,
        code: ev.code,
        ...(ev.request != null ? { request: ev.request } : {}),
      });
    } else if (ev.kind === "gap") {
      gapCount += 1;
      seq += 1;
      eventsV3.push({
        ...mkBase(seq),
        kind: "gap",
        reason: ev.reason,
        lost: ev.lost ?? 0,
      });
    }
  }

  return {
    version: "3.0",
    major: PROTOCOL_MAJOR,
    minor: 0,
    sessionId: v2.sessionId,
    appVersion: v2.appVersion,
    platform: v2.platform,
    title: `[Legacy v2] ${v2.title || v2.sessionId}`,
    legacyV2Converted: true,
    surfaces: {
      [String(surfaceId)]: {
        surfaceId,
        windowInstance: 1,
        spaceId: 1,
        root,
        kind: "main_window",
        labelCode: "legacy_v2_surface",
        viewport: initialVp,
      },
    },
    timeRange: v2.timeRange || { startUs: 0, endUs: 0, durationUs: 0 },
    privacyPolicy: {
      policyVersion: "3.0",
      defaultLevel: "mask_text",
      precedence: "MaskSubtree > MaskText > SafeStatic",
      boundaryStatement: "Converted read-only from legacy Protocol v2.0 archive; legacy input lengths and masked text lengths were stripped.",
      inputRedaction: "char_len omitted (None)",
      sensitiveTapRedaction: "snapped to outer MaskSubtree container",
      safeStaticLabelCount: v2.privacyPolicy?.safeStaticLabelCount ?? 0,
    },
    markDictionary: v2.markDictionary || [],
    roleDictionary: [],
    testIdDictionary: [],
    coverage: {
      sourcesPresent: ["legacy_v2"],
      supportedEvents: ["trace_batch", "touch", "pointer", "scroll", "viewport_insets", "mark", "gap"],
      placeholderKinds: v2.coverage?.placeholderKinds || {},
      skippedItems: v2.coverage?.skippedItems ?? 0,
      notes: [
        "Converted read-only from legacy Protocol v2.0 archive.",
        "Legacy input lengths, masked text lengths, and raw checkpoints were stripped on load.",
      ],
    },
    integrity: {
      status: gapCount > 0 ? "partial_gap" : "complete",
      gapCount,
      lostOps: v2.integrity?.lostOps ?? 0,
      evictedKeyframes: v2.integrity?.evictedCheckpoints ?? 0,
      eventCount: eventsV3.length,
      eventsChecksum: "legacy-v2-upgraded",
      segmentChecksums: [],
      stopReason: v2.integrity?.stopReason ?? null,
    },
    events: eventsV3,
  };
}

/**
 * Local in-browser first-layer redacting importer for raw `nsh test --trace` text output.
 * Mirrors `crates/nsh-replay-protocol/src/trace_import.rs`.
 */
export function importNshTestTraceText(rawText, target = "local-dev") {
  const ALLOWED_VERBS = new Set([
    "mount", "initial", "press", "tap", "long_press", "type", "compose",
    "scroll", "swipe", "wait", "focus", "blur", "resize", "back", "close", "open",
  ]);
  const lines = String(rawText || "").replace(/\r\n/g, "\n").split("\n");
  const events = [];
  let seq = 0;
  let batchOrdinal = 0;
  let gapCount = 0;
  let current = null;
  const knownNodes = new Set([0]);
  const secureNodes = new Set();
  const emittedSecure = new Set();

  const parseNum = (body, key) => {
    const m = body.match(new RegExp(`(?:^|[{,\\s])${key}\\s*:\\s*(-?\\d+(?:\\.\\d+)?)`));
    return m ? Number(m[1]) : null;
  };
  const parseBool = (body, key) => {
    const m = body.match(new RegExp(`(?:^|[{,\\s])${key}\\s*:\\s*(true|false)`));
    return m ? m[1] === "true" : null;
  };

  const flush = (b) => {
    if (!b) return;
    if (b.lines.length !== b.expected) {
      gapCount += 1;
      seq += 1;
      events.push({
        seq,
        surfaceId: 1,
        epoch: 1,
        windowInstance: 1,
        spaceId: 1,
        source: "trace_model_l3",
        evidence: "trace_model",
        timeKind: "ordinal",
        ordinal: batchOrdinal + 1,
        kind: "gap",
        reason: "trace_parse_isolation",
        lost: Math.max(1, Math.abs(b.expected - b.lines.length)),
      });
      return;
    }
    const ops = [];
    let skipped = 0;
    for (const line of b.lines) {
      const t = line.trim();
      if (t.startsWith("Create")) {
        const id = parseNum(t, "id");
        const km = t.match(/kind\s*:\s*([A-Za-z]+)/);
        if (id != null && !knownNodes.has(id)) {
          knownNodes.add(id);
          ops.push({ op: "create", id, kind: (km?.[1] || "view").toLowerCase(), privacy: "mask_text", gen: 1 });
        }
      } else if (t.startsWith("Insert")) {
        const parent = parseNum(t, "parent");
        const child = parseNum(t, "child");
        if (parent != null && child != null && parent !== child) {
          ops.push({ op: "insert", parent, child });
        }
      } else if (t.startsWith("Delete")) {
        const id = parseNum(t, "id");
        if (id != null) {
          knownNodes.delete(id);
          ops.push({ op: "delete", id });
        }
      } else if (t.startsWith("Frame {") || t.startsWith("Frame{")) {
        const id = parseNum(t, "id");
        const x = parseNum(t, "x");
        const y = parseNum(t, "y");
        const w = parseNum(t, "w");
        const h = parseNum(t, "h");
        if (id != null && x != null && y != null && w != null && h != null) {
          ops.push({ op: "frame", id, x, y, w, h });
        }
      } else if (t.startsWith("Text")) {
        const id = parseNum(t, "id");
        if (id != null) {
          ops.push({ op: "text", id, display: "[REDACTED TRACE TEXT]", masked: true });
        }
      } else if (t.startsWith("InputValue") || t.startsWith("Input")) {
        const id = parseNum(t, "id");
        if (id != null) {
          const isSec = Boolean(parseBool(t, "secure") || parseBool(t, "masked") || secureNodes.has(id));
          if (isSec) secureNodes.add(id);
          if (!isSec || !emittedSecure.has(id)) {
            if (isSec) emittedSecure.add(id);
            ops.push({ op: "input", id, redacted: true, secure: isSec, ime_composing: false });
          }
        }
      } else {
        skipped += 1;
      }
    }
    if (ops.length === 0 && b.verb === "type") return;
    batchOrdinal += 1;
    seq += 1;
    events.push({
      seq,
      surfaceId: 1,
      epoch: 1,
      windowInstance: 1,
      spaceId: 1,
      source: "trace_model_l3",
      evidence: "trace_model",
      timeKind: "ordinal",
      ordinal: batchOrdinal,
      kind: "trace_batch",
      step_verb: b.verb,
      batch_ordinal: batchOrdinal,
      ops,
      skipped,
    });
  };

  for (const rawLine of lines) {
    const line = rawLine.replace(/\x1b\[[0-9;]*[A-Za-z]/g, "");
    const hm = line.match(/^── (.+): (\d+) items$/);
    if (hm) {
      flush(current);
      const rawVerb = hm[1].trim().split(/[(\s:/]/)[0].toLowerCase();
      current = {
        verb: ALLOWED_VERBS.has(rawVerb) ? rawVerb : "step",
        expected: Number(hm[2]),
        lines: [],
      };
    } else if (line.startsWith("   ") && line.trim() && current) {
      current.lines.push(line);
    }
  }
  flush(current);

  if (events.length === 0) {
    throw new Error("No valid `── <step>: <N> items` batches found in trace text");
  }

  return {
    version: "3.0",
    major: PROTOCOL_MAJOR,
    minor: 0,
    sessionId: "sess_browser_trace_l3",
    appVersion: "nsh-test-trace (local)",
    platform: `Dev Trace (${target})`,
    title: `Dev Trace Import (${target}) · Redacted Model`,
    legacyV2Converted: false,
    surfaces: {
      "1": {
        surfaceId: 1,
        windowInstance: 1,
        spaceId: 1,
        root: 0,
        kind: "trace_virtual",
        labelCode: `trace_${target}`,
        viewport: { w: 390, h: 844, insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] }, scaleFactor: 1 },
      },
    },
    timeRange: { startUs: 0, endUs: 0, durationUs: 0 },
    privacyPolicy: {
      policyVersion: "3.0",
      defaultLevel: "mask_text",
      precedence: "MaskSubtree > MaskText > SafeStatic",
      boundaryStatement: "Browser local Dev Trace L3 import stripped plaintext and input counts before queueing.",
      inputRedaction: "char_len omitted (None)",
      sensitiveTapRedaction: "trace_model only",
      safeStaticLabelCount: 0,
    },
    markDictionary: [],
    roleDictionary: [],
    testIdDictionary: [],
    coverage: {
      sourcesPresent: ["trace_model_l3"],
      supportedEvents: ["trace_batch", "gap"],
      placeholderKinds: {},
      skippedItems: 0,
      notes: ["Evidence level: trace_model (not on-screen production proof)."],
    },
    integrity: {
      status: gapCount > 0 ? "partial_gap" : "complete",
      gapCount,
      lostOps: 0,
      evictedKeyframes: 0,
      eventCount: events.length,
      eventsChecksum: "browser-l3-import",
      segmentChecksums: [],
      stopReason: null,
    },
    events,
  };
}

/**
 * Validates a v3.0 trace (or safely upgrades legacy v2.0 read-only first).
 * Returns `{ trace, report }` where `trace` is guaranteed to be Protocol v3.0.
 */
export function validateTrace(rawTrace, byteLength = null, limits = DEFAULT_IMPORT_LIMITS) {
  if (byteLength != null && byteLength > limits.maxFileBytes) {
    throw new Error(`File exceeds size limit (${byteLength} > ${limits.maxFileBytes} bytes)`);
  }
  if (!rawTrace || typeof rawTrace !== "object") {
    throw new Error("Invalid trace: root must be a JSON object");
  }

  let trace = rawTrace;
  let upgradedFromV2 = Boolean(rawTrace.legacyV2Converted);
  if (rawTrace.major === LEGACY_V2_MAJOR) {
    trace = upgradeV2ToV3(rawTrace, limits);
    upgradedFromV2 = true;
  } else if (rawTrace.major !== PROTOCOL_MAJOR) {
    throw new Error(
      `Unsupported protocol major version: ${rawTrace.major} (expected ${PROTOCOL_MAJOR})`
    );
  }

  if (!Array.isArray(trace.events)) {
    throw new Error("Invalid trace: missing events array");
  }
  if (!trace.integrity || typeof trace.integrity !== "object") {
    throw new Error("Invalid trace: missing integrity header");
  }
  if (trace.integrity.eventCount !== trace.events.length) {
    throw new Error(
      `Trace truncated: header reports ${trace.integrity.eventCount} events, found ${trace.events.length}`
    );
  }
  if (Array.isArray(trace.integrity.segmentChecksums) && trace.integrity.segmentChecksums.length > 0) {
    let covered = 0;
    for (const seg of trace.integrity.segmentChecksums) {
      covered += seg.eventCount || 0;
    }
    if (covered !== trace.events.length) {
      throw new Error(
        `Segment index mismatch: segments cover ${covered} events, file has ${trace.events.length}`
      );
    }
  }

  const surfaceStates = new Map();
  let totalNodes = 0;
  const surfacesObj = trace.surfaces || {};
  for (const [k, desc] of Object.entries(surfacesObj)) {
    const sid = Number(k);
    checkViewport(desc.viewport, limits.maxCoordAbs, 0);
    surfaceStates.set(sid, new SurfaceTopology(0, desc.root ?? 0));
    totalNodes += 1;
  }
  if (totalNodes > limits.maxNodes) {
    throw new Error(`Node count exceeded limit (${totalNodes} > ${limits.maxNodes}) at seq 0`);
  }

  let prevSeq = -1;
  let maxNodesSeen = Math.max(1, surfaceStates.size);
  let maxDepthSeen = 1;
  let gapCount = 0;

  for (let i = 0; i < trace.events.length; i += 1) {
    const ev = trace.events[i];
    if (!ev || typeof ev !== "object" || typeof ev.seq !== "number") {
      throw new Error(`Malformed event at index ${i}`);
    }
    if (i > 0 && ev.seq <= prevSeq) {
      throw new Error(`Non-monotonic seq at index ${i}: prev=${prevSeq}, curr=${ev.seq}`);
    }
    prevSeq = ev.seq;

    const sid = ev.surfaceId ?? 1;
    let st = surfaceStates.get(sid);
    if (!st) {
      const nextTotal = totalNodes + 1;
      if (nextTotal > limits.maxNodes) {
        throw new Error(`Node count exceeded limit (${nextTotal} > ${limits.maxNodes}) at seq ${ev.seq}`);
      }
      st = new SurfaceTopology(0, 0);
      surfaceStates.set(sid, st);
      totalNodes += 1;
      maxNodesSeen = Math.max(maxNodesSeen, totalNodes);
    }

    if ((ev.epoch ?? 1) > st.epoch) {
      totalNodes -= st.size;
      st.resetForEpoch(ev.epoch ?? 1);
      totalNodes += st.size;
    }

    const kind = ev.kind;
    if (kind === "register_node") {
      const nid = ev.node_id ?? ev.nodeId;
      const parent = ev.parent ?? null;
      const frame = ev.frame || [0, 0, 0, 0];
      for (const c of frame) checkCoord(c, limits.maxCoordAbs, ev.seq);
      if (parent != null) {
        if (parent === nid) {
          throw new Error(`Cycle detected involving node #${nid} on surface ${sid} at seq ${ev.seq}`);
        }
        if (!st.containsNode(parent)) {
          throw new Error(
            `Cross-surface or unknown parent #${parent} for child #${nid} on surface ${sid} at seq ${ev.seq}`
          );
        }
      }
      const isNew = !st.containsNode(nid);
      const nextTotal = totalNodes + (isNew ? 1 : 0);
      if (nextTotal > limits.maxNodes) {
        throw new Error(`Node count exceeded limit (${nextTotal} > ${limits.maxNodes}) at seq ${ev.seq}`);
      }
      const { depth, delta } = st.attachOrReparent(sid, nid, parent, limits.maxTreeDepth, ev.seq);
      totalNodes += delta;
      maxNodesSeen = Math.max(maxNodesSeen, totalNodes);
      maxDepthSeen = Math.max(maxDepthSeen, depth);
    } else if (kind === "update_node") {
      if (Array.isArray(ev.frame)) {
        for (const c of ev.frame) checkCoord(c, limits.maxCoordAbs, ev.seq);
      }
      if (ev.parent !== undefined) {
        const nid = ev.node_id ?? ev.nodeId;
        const newParent = ev.parent ?? null;
        if (newParent != null) {
          if (newParent === nid) {
            throw new Error(`Cycle detected involving node #${nid} on surface ${sid} at seq ${ev.seq}`);
          }
          if (!st.containsNode(newParent)) {
            throw new Error(
              `Cross-surface or unknown parent #${newParent} for child #${nid} on surface ${sid} at seq ${ev.seq}`
            );
          }
        }
        const isNew = !st.containsNode(nid);
        const nextTotal = totalNodes + (isNew ? 1 : 0);
        if (nextTotal > limits.maxNodes) {
          throw new Error(`Node count exceeded limit (${nextTotal} > ${limits.maxNodes}) at seq ${ev.seq}`);
        }
        const { depth, delta } = st.attachOrReparent(sid, nid, newParent, limits.maxTreeDepth, ev.seq);
        totalNodes += delta;
        maxNodesSeen = Math.max(maxNodesSeen, totalNodes);
        maxDepthSeen = Math.max(maxDepthSeen, depth);
      }
    } else if (kind === "unregister_node") {
      const nid = ev.node_id ?? ev.nodeId;
      if (st.removeNode(nid)) {
        totalNodes -= 1;
      }
    } else if (kind === "input_state") {
      const redacted = Boolean(ev.redacted);
      const secure = Boolean(ev.secure);
      const ime = Boolean(ev.ime_composing ?? ev.imeComposing);
      const charLen = ev.char_len ?? ev.charLen;
      const bucket = ev.state_bucket ?? ev.stateBucket;
      if ((redacted || secure || ime) && (charLen != null || bucket != null)) {
        throw new Error(`Sensitive/redacted input leaked charLen at seq ${ev.seq}`);
      }
    } else if (kind === "touch" || kind === "pointer") {
      checkCoord(ev.x, limits.maxCoordAbs, ev.seq);
      checkCoord(ev.y, limits.maxCoordAbs, ev.seq);
    } else if (kind === "scroll") {
      const off = ev.offset || [0, 0];
      checkCoord(off[0], limits.maxCoordAbs, ev.seq);
      checkCoord(off[1], limits.maxCoordAbs, ev.seq);
    } else if (kind === "viewport_insets" || kind === "surface_lifecycle") {
      checkViewport(ev.viewport, limits.maxCoordAbs, ev.seq);
    } else if (kind === "native_snapshot") {
      checkViewport(ev.viewport, limits.maxCoordAbs, ev.seq);
      for (const n of ev.nodes || []) {
        for (const c of n.frame || [0, 0, 0, 0]) checkCoord(c, limits.maxCoordAbs, ev.seq);
      }
    } else if (kind === "trace_batch") {
      let topologyChanged = false;
      for (const op of ev.ops || []) {
        if (op.op === "create") {
          topologyChanged = true;
          if (st.containsNode(op.id) && op.id !== st.root) {
            throw new Error(`Duplicate active node (${sid}, ${op.id}) at seq ${ev.seq}`);
          }
          totalNodes += st.setParentUnchecked(op.id, null);
          if (totalNodes > limits.maxNodes) {
            throw new Error(`Node count exceeded limit (${totalNodes} > ${limits.maxNodes}) at seq ${ev.seq}`);
          }
          maxNodesSeen = Math.max(maxNodesSeen, totalNodes);
        } else if (op.op === "insert") {
          topologyChanged = true;
          if (op.parent === op.child) {
            throw new Error(`Cycle detected involving node #${op.child} on surface ${sid} at seq ${ev.seq}`);
          }
          totalNodes += st.setParentUnchecked(op.child, op.parent);
          if (totalNodes > limits.maxNodes) {
            throw new Error(`Node count exceeded limit (${totalNodes} > ${limits.maxNodes}) at seq ${ev.seq}`);
          }
          maxNodesSeen = Math.max(maxNodesSeen, totalNodes);
        } else if (op.op === "remove") {
          topologyChanged = true;
          st.detachUnchecked(op.id);
        } else if (op.op === "delete") {
          topologyChanged = true;
          if (st.deleteUnchecked(op.id)) {
            totalNodes -= 1;
          }
        } else if (op.op === "frame") {
          for (const c of [op.x, op.y, op.w, op.h]) checkCoord(c, limits.maxCoordAbs, ev.seq);
        } else if (op.op === "input") {
          const charLen = op.char_len ?? op.charLen;
          if ((op.redacted || op.secure || op.ime_composing) && charLen != null) {
            throw new Error(`Sensitive/redacted input op leaked charLen at seq ${ev.seq}`);
          }
        }
      }
      if (topologyChanged) {
        maxDepthSeen = Math.max(maxDepthSeen, st.rebuildAndValidateDepths(sid, limits.maxTreeDepth, ev.seq));
      }
    } else if (kind === "keyframe") {
      const state = ev.state;
      const entries = Object.entries(state.nodes || {});
      if (entries.length > limits.maxNodes) {
        throw new Error(`Node count exceeded limit (${entries.length} > ${limits.maxNodes}) at seq ${ev.seq}`);
      }
      checkViewport(state.viewport, limits.maxCoordAbs, ev.seq);
      const prevLen = st.size;
      st.clearForKeyframe();
      for (const [nk, n] of entries) {
        const nid = Number(nk);
        for (const c of n.frame || [0, 0, 0, 0]) checkCoord(c, limits.maxCoordAbs, ev.seq);
        if (n.inputState && (n.inputState.redacted || n.inputState.secure || n.inputState.imeComposing) && n.inputState.charLen != null) {
          throw new Error(`Keyframe leaked sensitive input charLen at seq ${ev.seq}`);
        }
        st.setParentUnchecked(nid, n.parent ?? null);
      }
      const nextTotal = totalNodes - prevLen + st.size;
      if (nextTotal > limits.maxNodes) {
        throw new Error(`Node count exceeded limit (${nextTotal} > ${limits.maxNodes}) at seq ${ev.seq}`);
      }
      totalNodes = nextTotal;
      maxNodesSeen = Math.max(maxNodesSeen, totalNodes);
      maxDepthSeen = Math.max(maxDepthSeen, st.rebuildAndValidateDepths(state.surfaceId ?? sid, limits.maxTreeDepth, ev.seq));
    } else if (kind === "gap") {
      gapCount += 1;
    }
  }

  return {
    trace,
    report: {
      eventCount: trace.events.length,
      surfaceCount: surfaceStates.size,
      maxNodesSeen,
      maxDepthSeen,
      gapCount,
      upgradedFromV2,
    },
  };
}

export function lifecycleKey(surfaceId, epoch, id, createdSeq) {
  return `s${surfaceId}:e${epoch}:n${id}:c${createdSeq}`;
}

function makeEmptySurfaceMirror(desc, epoch) {
  const root = desc?.root ?? 0;
  const vp = structuredClone(
    desc?.viewport || {
      w: 390,
      h: 844,
      insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] },
      scaleFactor: 1,
    }
  );
  const nodes = new Map();
  nodes.set(root, {
    id: root,
    gen: 1,
    kind: "root",
    privacy: "mask_text",
    roleCode: "surface_root",
    testIdCode: null,
    parent: null,
    children: [],
    frame: [0, 0, vp.w, vp.h],
    style: { bg: null, radius: 0, opacity: 1, overflowHidden: false, hidden: false, borderColor: null, borderWidth: 0 },
    pointerEvents: "auto",
    text: null,
    textMasked: false,
    textCharLen: null,
    textStyle: null,
    inputState: null,
    scrollContent: null,
    scrollOffset: [0, 0],
    modalState: null,
    placeholder: null,
    createdSeq: 0,
    lastChangeSeq: 0,
  });
  return {
    surfaceId: desc?.surfaceId ?? 1,
    windowInstance: desc?.windowInstance ?? 1,
    spaceId: desc?.spaceId ?? 1,
    root,
    epoch,
    viewport: vp,
    nodes,
    treeOrder: [root],
    nativeSnapshot: null,
    lastTouch: null,
    activeGap: null,
    nextGen: 2,
    corrupted: false,
  };
}

function cloneMirrorFromKeyframe(rawState) {
  const nodes = new Map();
  for (const [k, n] of Object.entries(rawState.nodes || {})) {
    const id = Number(k);
    nodes.set(id, {
      id,
      gen: n.gen ?? 1,
      kind: n.kind || "view",
      privacy: n.privacy || "mask_text",
      roleCode: n.roleCode ?? null,
      testIdCode: n.testIdCode ?? null,
      parent: n.parent ?? null,
      children: Array.isArray(n.children) ? [...n.children] : [],
      frame: Array.isArray(n.frame) ? [...n.frame] : [0, 0, 0, 0],
      style: {
        bg: n.style?.bg ?? null,
        radius: n.style?.radius ?? 0,
        opacity: n.style?.opacity ?? 1,
        overflowHidden: Boolean(n.style?.overflowHidden),
        hidden: Boolean(n.style?.hidden),
        borderColor: n.style?.borderColor ?? null,
        borderWidth: n.style?.borderWidth ?? 0,
      },
      pointerEvents: n.pointerEvents || "auto",
      text: n.text ?? null,
      textMasked: Boolean(n.textMasked),
      textCharLen: n.textCharLen ?? null,
      textStyle: n.textStyle ? { ...n.textStyle } : null,
      inputState: n.inputState ? { ...n.inputState } : null,
      scrollContent: Array.isArray(n.scrollContent) ? [...n.scrollContent] : null,
      scrollOffset: Array.isArray(n.scrollOffset) ? [...n.scrollOffset] : [0, 0],
      modalState: n.modalState ? { ...n.modalState } : null,
      placeholder: n.placeholder ? { ...n.placeholder } : null,
      createdSeq: n.createdSeq ?? 0,
      lastChangeSeq: n.lastChangeSeq ?? 0,
    });
  }
  return {
    surfaceId: rawState.surfaceId,
    windowInstance: rawState.windowInstance ?? 1,
    spaceId: rawState.spaceId ?? 1,
    root: rawState.root ?? 0,
    epoch: rawState.epoch ?? 1,
    viewport: structuredClone(rawState.viewport),
    nodes,
    treeOrder: Array.isArray(rawState.treeOrder) ? [...rawState.treeOrder] : [rawState.root ?? 0],
    nativeSnapshot: rawState.nativeSnapshot ? structuredClone(rawState.nativeSnapshot) : null,
    lastTouch: rawState.lastTouch ? structuredClone(rawState.lastTouch) : null,
    activeGap: null,
    nextGen: rawState.nextGen ?? 2,
    corrupted: Boolean(rawState.corrupted),
  };
}

function applyOpToSurfaceMirror(mirror, op, seq) {
  switch (op.op) {
    case "create": {
      const gen = op.gen > 0 ? op.gen : mirror.nextGen++;
      mirror.nextGen = Math.max(mirror.nextGen, gen + 1);
      mirror.nodes.set(op.id, {
        id: op.id,
        gen,
        kind: op.kind || "view",
        privacy: op.privacy || "mask_text",
        roleCode: null,
        testIdCode: op.test_id_code ?? op.testIdCode ?? null,
        parent: null,
        children: [],
        frame: [0, 0, 0, 0],
        style: { bg: null, radius: 0, opacity: 1, overflowHidden: false, hidden: false, borderColor: null, borderWidth: 0 },
        pointerEvents: "auto",
        text: null,
        textMasked: false,
        textCharLen: null,
        textStyle: null,
        inputState: null,
        scrollContent: null,
        scrollOffset: [0, 0],
        modalState: null,
        placeholder: null,
        createdSeq: seq,
        lastChangeSeq: seq,
      });
      if (!mirror.treeOrder.includes(op.id)) mirror.treeOrder.push(op.id);
      break;
    }
    case "insert": {
      const child = mirror.nodes.get(op.child);
      if (child?.parent != null) {
        const oldP = mirror.nodes.get(child.parent);
        if (oldP) oldP.children = oldP.children.filter((c) => c !== op.child);
      }
      const p = mirror.nodes.get(op.parent);
      if (p) {
        p.children = p.children.filter((c) => c !== op.child);
        if (op.before != null) {
          const idx = p.children.indexOf(op.before);
          if (idx >= 0) p.children.splice(idx, 0, op.child);
          else p.children.push(op.child);
        } else {
          p.children.push(op.child);
        }
        p.lastChangeSeq = seq;
      }
      if (child) {
        child.parent = op.parent;
        child.lastChangeSeq = seq;
      }
      break;
    }
    case "remove": {
      const n = mirror.nodes.get(op.id);
      if (n?.parent != null) {
        const p = mirror.nodes.get(n.parent);
        if (p) p.children = p.children.filter((c) => c !== op.id);
        n.parent = null;
        n.lastChangeSeq = seq;
      }
      break;
    }
    case "delete": {
      const n = mirror.nodes.get(op.id);
      if (n) {
        if (n.parent != null) {
          const p = mirror.nodes.get(n.parent);
          if (p) p.children = p.children.filter((c) => c !== op.id);
        }
        for (const cid of n.children) {
          const c = mirror.nodes.get(cid);
          if (c && c.parent === op.id) c.parent = null;
        }
        mirror.nodes.delete(op.id);
      }
      mirror.treeOrder = mirror.treeOrder.filter((id) => id !== op.id);
      break;
    }
    case "frame": {
      const n = mirror.nodes.get(op.id);
      if (n) {
        n.frame = [op.x, op.y, op.w, op.h];
        n.lastChangeSeq = seq;
      }
      break;
    }
    case "style": {
      const n = mirror.nodes.get(op.id);
      if (n) {
        n.style = {
          bg: op.bg ?? null,
          radius: op.radius ?? 0,
          opacity: op.opacity ?? 1,
          overflowHidden: Boolean(op.overflow_hidden ?? op.overflowHidden),
          hidden: Boolean(op.hidden),
          borderColor: op.border_color ?? op.borderColor ?? null,
          borderWidth: op.border_width ?? op.borderWidth ?? 0,
        };
        n.lastChangeSeq = seq;
      }
      break;
    }
    case "text": {
      const n = mirror.nodes.get(op.id);
      if (n) {
        n.text = op.display;
        n.textMasked = Boolean(op.masked);
        n.textCharLen = op.char_len ?? op.charLen ?? null;
        n.textStyle = op.style ? { ...op.style } : null;
        n.lastChangeSeq = seq;
      }
      break;
    }
    case "input": {
      const n = mirror.nodes.get(op.id);
      if (n) {
        n.inputState = {
          redacted: Boolean(op.redacted),
          secure: Boolean(op.secure),
          imeComposing: Boolean(op.ime_composing ?? op.imeComposing),
          charLen: op.char_len ?? op.charLen ?? null,
          stateBucket: null,
        };
        n.lastChangeSeq = seq;
      }
      break;
    }
    case "scroll_content": {
      const n = mirror.nodes.get(op.id);
      if (n) {
        n.scrollContent = [op.w, op.h];
        n.lastChangeSeq = seq;
      }
      break;
    }
    case "modal": {
      const n = mirror.nodes.get(op.id);
      if (n) {
        n.modalState = {
          presented: Boolean(op.presented),
          animation: op.animation || "",
          presentation: op.presentation || "",
        };
        n.lastChangeSeq = seq;
      }
      break;
    }
    case "placeholder": {
      const n = mirror.nodes.get(op.id);
      if (n) {
        n.placeholder = { control: op.control, reason: op.reason };
        n.lastChangeSeq = seq;
      }
      break;
    }
    case "tree_order": {
      mirror.treeOrder = [...(op.order || [])];
      break;
    }
    default:
      break;
  }
}

function applyEventToSurfaceMirror(mirror, ev, desc) {
  if ((ev.surfaceId ?? 1) !== mirror.surfaceId) return mirror;

  if (ev.kind === "keyframe") {
    return cloneMirrorFromKeyframe(ev.state);
  }
  if (ev.kind === "gap") {
    mirror.corrupted = true;
    mirror.activeGap = { seq: ev.seq, reason: ev.reason, lost: ev.lost, tUs: ev.tUs ?? 0 };
    return mirror;
  }

  const evEpoch = ev.epoch ?? 1;
  if (evEpoch > mirror.epoch) {
    mirror = makeEmptySurfaceMirror(desc || { surfaceId: mirror.surfaceId, root: mirror.root, viewport: mirror.viewport }, evEpoch);
  }
  if (mirror.corrupted) return mirror;

  const seq = ev.seq;
  if (ev.kind === "surface_lifecycle") {
    mirror.viewport = structuredClone(ev.viewport);
    const rootNode = mirror.nodes.get(mirror.root);
    if (rootNode) {
      rootNode.frame = [0, 0, ev.viewport.w, ev.viewport.h];
      rootNode.lastChangeSeq = seq;
    }
    if (ev.action === "close") {
      for (const id of [...mirror.nodes.keys()]) {
        if (id !== mirror.root) mirror.nodes.delete(id);
      }
      if (rootNode) rootNode.children = [];
      mirror.treeOrder = [mirror.root];
      mirror.lastTouch = null;
    }
  } else if (ev.kind === "register_node") {
    const nid = ev.node_id ?? ev.nodeId;
    const gen = (ev.generation ?? 1) > 0 ? ev.generation : mirror.nextGen++;
    mirror.nextGen = Math.max(mirror.nextGen, gen + 1);

    const prev = mirror.nodes.get(nid);
    if (prev?.parent != null) {
      const oldP = mirror.nodes.get(prev.parent);
      if (oldP) oldP.children = oldP.children.filter((c) => c !== nid);
    }

    const style = ev.style || {};
    const node = {
      id: nid,
      gen,
      kind: ev.view_kind ?? ev.viewKind ?? "view",
      privacy: ev.privacy || "mask_text",
      roleCode: ev.role_code ?? ev.roleCode ?? null,
      testIdCode: ev.test_id_code ?? ev.testIdCode ?? null,
      parent: ev.parent ?? null,
      children: prev ? [...prev.children] : [],
      frame: Array.isArray(ev.frame) ? [...ev.frame] : [0, 0, 0, 0],
      style: {
        bg: style.bg ?? null,
        radius: style.radius ?? 0,
        opacity: style.opacity ?? 1,
        overflowHidden: Boolean(style.overflowHidden ?? style.overflow_hidden),
        hidden: Boolean(style.hidden),
        borderColor: style.borderColor ?? style.border_color ?? null,
        borderWidth: style.borderWidth ?? style.border_width ?? 0,
      },
      pointerEvents: ev.pointer_events ?? ev.pointerEvents ?? "auto",
      text: ev.text ? ev.text.display : null,
      textMasked: Boolean(ev.text?.masked),
      textCharLen: ev.text?.charLen ?? ev.text?.char_len ?? null,
      textStyle: ev.text?.style ? { ...ev.text.style } : null,
      inputState: prev?.inputState ?? null,
      scrollContent: ev.scroll_content ?? ev.scrollContent ?? null,
      scrollOffset: prev?.scrollOffset ?? [0, 0],
      modalState: ev.modal ? { ...ev.modal } : null,
      placeholder: ev.placeholder ? { ...ev.placeholder } : null,
      createdSeq: seq,
      lastChangeSeq: seq,
    };
    mirror.nodes.set(nid, node);
    if (node.parent != null) {
      const p = mirror.nodes.get(node.parent);
      if (p && !p.children.includes(nid)) {
        p.children.push(nid);
        p.lastChangeSeq = seq;
      }
    }
    if (!mirror.treeOrder.includes(nid)) mirror.treeOrder.push(nid);
  } else if (ev.kind === "update_node") {
    const nid = ev.node_id ?? ev.nodeId;
    const node = mirror.nodes.get(nid);
    if (node) {
      if (Array.isArray(ev.frame)) node.frame = [...ev.frame];
      if (ev.style) {
        node.style = {
          bg: ev.style.bg ?? null,
          radius: ev.style.radius ?? 0,
          opacity: ev.style.opacity ?? 1,
          overflowHidden: Boolean(ev.style.overflowHidden ?? ev.style.overflow_hidden),
          hidden: Boolean(ev.style.hidden),
          borderColor: ev.style.borderColor ?? ev.style.border_color ?? null,
          borderWidth: ev.style.borderWidth ?? ev.style.border_width ?? 0,
        };
      }
      if (ev.text) {
        node.text = ev.text.display;
        node.textMasked = Boolean(ev.text.masked);
        node.textCharLen = ev.text.charLen ?? ev.text.char_len ?? null;
      }
      if (ev.scroll_content || ev.scrollContent) {
        node.scrollContent = [...(ev.scroll_content || ev.scrollContent)];
      }
      if (ev.modal) node.modalState = { ...ev.modal };
      if (ev.privacy) node.privacy = ev.privacy;
      if (ev.pointer_events || ev.pointerEvents) node.pointerEvents = ev.pointer_events || ev.pointerEvents;
      node.lastChangeSeq = seq;
    }
  } else if (ev.kind === "unregister_node") {
    const nid = ev.node_id ?? ev.nodeId;
    const removed = mirror.nodes.get(nid);
    if (removed) {
      if (removed.parent != null) {
        const p = mirror.nodes.get(removed.parent);
        if (p) p.children = p.children.filter((c) => c !== nid);
      }
      for (const cid of removed.children) {
        const c = mirror.nodes.get(cid);
        if (c && c.parent === nid) c.parent = null;
      }
      mirror.nodes.delete(nid);
    }
    mirror.treeOrder = mirror.treeOrder.filter((id) => id !== nid);
  } else if (ev.kind === "viewport_insets") {
    mirror.viewport = structuredClone(ev.viewport);
    const rootNode = mirror.nodes.get(mirror.root);
    if (rootNode) {
      rootNode.frame = [0, 0, ev.viewport.w, ev.viewport.h];
      rootNode.lastChangeSeq = seq;
    }
  } else if (ev.kind === "scroll") {
    const nid = ev.node_id ?? ev.nodeId;
    const node = mirror.nodes.get(nid);
    if (node) {
      node.scrollOffset = [...(ev.offset || [0, 0])];
      if (ev.content_size || ev.contentSize) {
        node.scrollContent = [...(ev.content_size || ev.contentSize)];
      }
      node.lastChangeSeq = seq;
    }
  } else if (ev.kind === "touch") {
    if (ev.phase === "start") {
      mirror.lastTouch = {
        seq,
        tUs: ev.tUs ?? null,
        x: ev.x,
        y: ev.y,
        target: ev.target ?? null,
        targetResolution: ev.target_resolution ?? ev.targetResolution ?? "unknown",
        masked: Boolean(ev.masked),
        activatedHandler: null,
        suppressedReason: null,
      };
    }
  } else if (ev.kind === "activation") {
    if (mirror.lastTouch) {
      mirror.lastTouch.activatedHandler = ev.handler_node ?? ev.handlerNode ?? null;
      if (ev.suppressed_reason || ev.suppressedReason) {
        mirror.lastTouch.suppressedReason = ev.suppressed_reason || ev.suppressedReason;
      }
    }
  } else if (ev.kind === "input_state") {
    const nid = ev.node_id ?? ev.nodeId;
    const node = mirror.nodes.get(nid);
    if (node) {
      node.inputState = {
        redacted: Boolean(ev.redacted),
        secure: Boolean(ev.secure),
        imeComposing: Boolean(ev.ime_composing ?? ev.imeComposing),
        charLen: ev.char_len ?? ev.charLen ?? null,
        stateBucket: ev.state_bucket ?? ev.stateBucket ?? null,
      };
      node.lastChangeSeq = seq;
    }
  } else if (ev.kind === "native_snapshot") {
    mirror.viewport = structuredClone(ev.viewport);
    mirror.nativeSnapshot = {
      snapshotId: ev.snapshot_id ?? ev.snapshotId,
      seq,
      capturedAtUs: ev.captured_at_us ?? ev.capturedAtUs ?? ev.tUs ?? null,
      partial: Boolean(ev.partial),
      partialReason: ev.partial_reason ?? ev.partialReason ?? null,
      nodes: structuredClone(ev.nodes || []),
    };
  } else if (ev.kind === "trace_batch") {
    for (const op of ev.ops || []) {
      applyOpToSurfaceMirror(mirror, op, seq);
    }
  }
  return mirror;
}

export const EVENT_CATEGORIES = Object.freeze([
  "interaction",
  "structural",
  "probe",
  "mark",
  "gap",
]);

export function classifyEventCategory(ev) {
  if (!ev) return "structural";
  const kind = ev.kind;
  if (kind === "gap") return "gap";
  if (kind === "mark") return "mark";
  if (kind === "native_snapshot" || ev.source === "native_probe_l2") return "probe";
  if (
    kind === "touch" ||
    kind === "pointer" ||
    kind === "scroll" ||
    kind === "activation" ||
    kind === "input_state"
  ) {
    return "interaction";
  }
  return "structural";
}

function extractNodeId(val) {
  if (val == null) return null;
  if (typeof val === "number") return val;
  if (typeof val === "object") {
    const id = val.nodeId ?? val.node_id;
    return id != null ? id : null;
  }
  return null;
}

function summarizeIndexedEvent(ev, nodeId, testIdCode, reason, markLabel) {
  switch (ev.kind) {
    case "touch": {
      const phase = ev.phase || "start";
      const coords = ev.x != null && ev.y != null ? ` (${Math.round(ev.x)}, ${Math.round(ev.y)})` : "";
      const tgt = nodeId != null ? ` #${nodeId}` : "";
      const tid = testIdCode ? ` · ${testIdCode}` : "";
      const mask = ev.masked ? " [masked]" : "";
      return `${phase}${coords}${tgt}${tid}${mask}`;
    }
    case "pointer": {
      const phase = ev.phase || "move";
      const coords = ev.x != null && ev.y != null ? ` (${Math.round(ev.x)}, ${Math.round(ev.y)})` : "";
      const mask = ev.masked ? " [masked]" : "";
      return `${phase}${coords}${mask}`;
    }
    case "scroll": {
      const off = Array.isArray(ev.offset) ? ` (${Math.round(ev.offset[0])}, ${Math.round(ev.offset[1])})` : "";
      const tgt = nodeId != null ? `#${nodeId}` : "";
      const tid = testIdCode ? ` · ${testIdCode}` : "";
      const fin = ev.final ? " final" : "";
      return `${tgt}${tid}${off}${fin}`.trim();
    }
    case "activation": {
      const handlerId = extractNodeId(ev.handler_node ?? ev.handlerNode);
      const tgt = handlerId != null ? `handler #${handlerId}` : (nodeId != null ? `#${nodeId}` : "");
      const tid = testIdCode ? ` · ${testIdCode}` : "";
      return reason ? `${tgt ? `${tgt}${tid} · ` : ""}${reason}` : (`${tgt}${tid}`.trim() || "activated");
    }
    case "input_state": {
      const tgt = nodeId != null ? `#${nodeId}` : "";
      const tid = testIdCode ? ` · ${testIdCode}` : "";
      const tag = ev.secure ? "secure REDACTED" : ev.redacted ? "REDACTED" : "input";
      return `${tgt}${tid} ${tag}`.trim();
    }
    case "mark": {
      const req = ev.request != null ? ` req #${ev.request}` : "";
      const base = markLabel || `${ev.namespace || "app"}.${ev.code || "mark"}`;
      return `${base}${req}`;
    }
    case "gap": {
      const lost = ev.lost != null ? ` (lost=${ev.lost})` : "";
      return `${reason || "gap"}${lost}`;
    }
    case "native_snapshot": {
      const sid = ev.snapshot_id ?? ev.snapshotId ?? "";
      const count = Array.isArray(ev.nodes) ? ev.nodes.length : 0;
      return `snapshot #${sid} (${count} nodes${ev.partial ? ", partial" : ""})`;
    }
    case "register_node":
    case "update_node":
    case "unregister_node": {
      const vk = ev.view_kind ?? ev.viewKind ?? "";
      const tgt = nodeId != null ? `#${nodeId}` : "";
      const tid = testIdCode ? ` · ${testIdCode}` : "";
      return `${tgt}${vk ? ` ${vk}` : ""}${tid}`.trim();
    }
    case "surface_lifecycle": {
      const act = ev.action || "update";
      const lbl = ev.label_code ?? ev.labelCode ?? "";
      return `${act}${lbl ? ` · ${lbl}` : ""}`;
    }
    case "viewport_insets": {
      const vp = ev.viewport;
      if (!vp) return "viewport";
      const kb = vp.insets?.keyboard?.[2] ?? 0;
      return `${Math.round(vp.w)}×${Math.round(vp.h)} pt${kb > 0 ? ` · kb=${Math.round(kb)}pt` : ""}`;
    }
    case "keyframe": {
      const count = ev.state?.nodes ? Object.keys(ev.state.nodes).length : 0;
      return `epoch #${ev.epoch ?? 1} (${count} nodes)`;
    }
    case "trace_batch": {
      const verb = ev.step_verb ?? ev.stepVerb ?? "batch";
      const count = Array.isArray(ev.ops) ? ev.ops.length : 0;
      return `${verb} (${count} ops)`;
    }
    default:
      return reason || (nodeId != null ? `#${nodeId}` : ev.kind || "");
  }
}

export function filterEventIndex(eventIndex, options = {}) {
  if (!Array.isArray(eventIndex) || eventIndex.length === 0) return [];
  const rawQuery = (options.query || "").trim().toLowerCase();
  const tokens = rawQuery ? rawQuery.split(/\s+/).filter(Boolean) : null;
  const categories = options.categories instanceof Set && options.categories.size > 0 ? options.categories : null;
  const sources = options.sources instanceof Set && options.sources.size > 0 ? options.sources : null;
  const surfaces = options.surfaces instanceof Set && options.surfaces.size > 0 ? options.surfaces : null;

  if (!tokens && !categories && !sources && !surfaces) {
    return eventIndex;
  }

  const out = [];
  for (let i = 0; i < eventIndex.length; i += 1) {
    const entry = eventIndex[i];
    if (categories && !categories.has(entry.category)) continue;
    if (sources && !sources.has(entry.source)) continue;
    if (surfaces && !surfaces.has(entry.surfaceId)) continue;
    if (tokens) {
      let allMatch = true;
      const hay = entry.searchText;
      for (let t = 0; t < tokens.length; t += 1) {
        if (!hay.includes(tokens[t])) {
          allMatch = false;
          break;
        }
      }
      if (!allMatch) continue;
    }
    out.push(entry);
  }
  return out;
}

export class ReplayEngine {
  constructor(rawTrace, byteLength = null, limits = DEFAULT_IMPORT_LIMITS) {
    const { trace, report } = validateTrace(rawTrace, byteLength, limits);
    this.validation = report;
    this.trace = trace;
    this.events = trace.events;

    this.surfaceDescriptors = new Map();
    for (const [k, desc] of Object.entries(trace.surfaces || {})) {
      this.surfaceDescriptors.set(Number(k), desc);
    }
    if (this.surfaceDescriptors.size === 0) {
      this.surfaceDescriptors.set(1, {
        surfaceId: 1,
        windowInstance: 1,
        spaceId: 1,
        root: 0,
        kind: "main_window",
        labelCode: "main",
        viewport: { w: 390, h: 844, insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] }, scaleFactor: 1 },
      });
    }
    this.surfaceIds = [...this.surfaceDescriptors.keys()].sort((a, b) => a - b);

    // Assign synthetic display clock for pure-ordinal L3 trace imports so timeline scrubbing works smoothly
    this.isOrdinalOnly = this.events.length > 0 && this.events.every((e) => e.timeKind === "ordinal");
    this.eventDisplayUs = this.events.map((e, idx) =>
      e.tUs != null ? e.tUs : idx * 500_000
    );

    this.startUs = this.eventDisplayUs[0] ?? 0;
    this.endUs = this.eventDisplayUs[this.eventDisplayUs.length - 1] ?? this.startUs;
    this.durationUs = Math.max(1, this.endUs - this.startUs);

    this.markDict = new Map();
    for (const entry of trace.markDictionary || []) {
      this.markDict.set(`${entry.namespace}:${entry.code}`, entry);
    }

    this._buildIndices();
  }

  _buildIndices() {
    this.keyframesBySurface = new Map();
    this.bookmarks = [];
    this.structuralIndices = [];
    this.gapRanges = [];
    this.requestThreads = new Map();
    this.sourcesPresent = new Set(this.trace.coverage?.sourcesPresent || []);
    this.eventIndex = new Array(this.events.length);
    this.eventCategoryCounts = {
      interaction: 0,
      structural: 0,
      probe: 0,
      mark: 0,
      gap: 0,
    };
    this.eventSourceCounts = new Map();
    this.eventSurfaceCounts = new Map();

    const activeGapBySurface = new Map();
    const knownNodeTestId = new Map();

    for (let i = 0; i < this.events.length; i += 1) {
      const ev = this.events[i];
      const sid = ev.surfaceId ?? 1;
      const tUs = this.eventDisplayUs[i];
      const src = ev.source || "unknown";
      if (ev.source) this.sourcesPresent.add(ev.source);

      if (ev.kind === "keyframe") {
        if (!this.keyframesBySurface.has(sid)) this.keyframesBySurface.set(sid, []);
        this.keyframesBySurface.get(sid).push({ idx: i, seq: ev.seq, tUs, epoch: ev.epoch ?? 1 });
        const kfNodes = ev.state?.nodes;
        if (kfNodes && typeof kfNodes === "object") {
          for (const [nidKey, n] of Object.entries(kfNodes)) {
            const tid = n?.testIdCode ?? n?.test_id_code ?? null;
            if (tid) knownNodeTestId.set(`${sid}:${nidKey}`, tid);
          }
        }
      }
      if (
        ev.kind === "register_node" ||
        ev.kind === "update_node" ||
        ev.kind === "unregister_node" ||
        ev.kind === "trace_batch" ||
        ev.kind === "native_snapshot" ||
        ev.kind === "surface_lifecycle"
      ) {
        this.structuralIndices.push(i);
      }
      if (ev.kind === "mark") {
        if (ev.code === "bookmark") {
          this.bookmarks.push({ idx: i, seq: ev.seq, tUs, surfaceId: sid, request: ev.request ?? null });
        }
        if (ev.request != null) {
          if (!this.requestThreads.has(ev.request)) this.requestThreads.set(ev.request, []);
          this.requestThreads.get(ev.request).push({
            idx: i,
            seq: ev.seq,
            tUs,
            surfaceId: sid,
            namespace: ev.namespace,
            code: ev.code,
          });
        }
      }
      if (ev.kind === "gap" && !activeGapBySurface.has(sid)) {
        activeGapBySurface.set(sid, {
          surfaceId: sid,
          startIdx: i,
          startUs: tUs,
          seq: ev.seq,
          reason: ev.reason,
          lost: ev.lost,
        });
      }

      const rawNodeId =
        extractNodeId(ev.node_id) ??
        extractNodeId(ev.nodeId) ??
        extractNodeId(ev.target) ??
        extractNodeId(ev.target_node) ??
        extractNodeId(ev.targetNode) ??
        extractNodeId(ev.handler_node) ??
        extractNodeId(ev.handlerNode) ??
        null;
      const directTestId = ev.test_id_code ?? ev.testIdCode ?? null;
      if (rawNodeId != null && directTestId) {
        knownNodeTestId.set(`${sid}:${rawNodeId}`, directTestId);
      }
      const testIdCode = directTestId ?? (rawNodeId != null ? (knownNodeTestId.get(`${sid}:${rawNodeId}`) ?? null) : null);
      const reason = ev.reason ?? ev.suppressed_reason ?? ev.suppressedReason ?? ev.partial_reason ?? ev.partialReason ?? null;
      const code = ev.code ?? null;
      const namespace = ev.namespace ?? null;
      const request = ev.request ?? null;
      const category = classifyEventCategory(ev);
      const markDictEntry = ev.kind === "mark" ? this.markDict.get(`${namespace}:${code}`) : null;
      const summary = summarizeIndexedEvent(ev, rawNodeId, testIdCode, reason, markDictEntry?.label ?? null);

      this.eventCategoryCounts[category] = (this.eventCategoryCounts[category] || 0) + 1;
      this.eventSourceCounts.set(src, (this.eventSourceCounts.get(src) || 0) + 1);
      this.eventSurfaceCounts.set(sid, (this.eventSurfaceCounts.get(sid) || 0) + 1);

      const searchParts = [
        `#${ev.seq ?? i + 1}`,
        String(ev.seq ?? i + 1),
        ev.kind || "",
        category,
        src,
        `s${sid}`,
      ];
      if (code) searchParts.push(String(code));
      if (namespace) searchParts.push(String(namespace));
      if (request != null) searchParts.push(`req`, `#${request}`, String(request));
      if (rawNodeId != null) searchParts.push(`#${rawNodeId}`, String(rawNodeId));
      if (testIdCode) searchParts.push(String(testIdCode));
      if (reason) searchParts.push(String(reason));
      if (ev.phase) searchParts.push(String(ev.phase));
      if (ev.step_verb ?? ev.stepVerb) searchParts.push(String(ev.step_verb ?? ev.stepVerb));
      if (ev.action) searchParts.push(String(ev.action));
      if (ev.view_kind ?? ev.viewKind) searchParts.push(String(ev.view_kind ?? ev.viewKind));
      if (ev.label_code ?? ev.labelCode) searchParts.push(String(ev.label_code ?? ev.labelCode));
      if (markDictEntry?.label) searchParts.push(String(markDictEntry.label));
      if (ev.kind === "native_snapshot" && Array.isArray(ev.nodes)) {
        for (let nIdx = 0; nIdx < ev.nodes.length; nIdx += 1) {
          const pn = ev.nodes[nIdx];
          const ptid = pn?.testIdCode ?? pn?.test_id_code;
          if (ptid) searchParts.push(String(ptid));
          const linked = pn?.linkedNodeId ?? pn?.linked_node_id;
          if (linked != null) searchParts.push(`#${linked}`, String(linked));
        }
      }

      this.eventIndex[i] = {
        idx: i,
        seq: ev.seq ?? i + 1,
        tUs,
        surfaceId: sid,
        kind: ev.kind || "unknown",
        category,
        source: src,
        code,
        namespace,
        request,
        nodeId: rawNodeId,
        testIdCode,
        reason,
        summary,
        searchText: searchParts.join(" ").toLowerCase(),
      };
    }

    for (const g of activeGapBySurface.values()) {
      const lastIdx = this.events.length - 1;
      this.gapRanges.push({
        ...g,
        endIdx: lastIdx,
        endUs: this.eventDisplayUs[lastIdx] ?? g.startUs,
      });
    }
  }

  defaultStartIndex() {
    if (this.bookmarks.length > 0) return this.bookmarks[0].idx;
    return this.events.length > 0 ? this.events.length - 1 : -1;
  }

  indexAtTime(targetUs) {
    if (this.events.length === 0) return -1;
    let lo = 0;
    let hi = this.events.length - 1;
    let best = 0;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (this.eventDisplayUs[mid] <= targetUs) {
        best = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    return best;
  }

  _nearestKeyframe(surfaceId, targetIdx) {
    const list = this.keyframesBySurface.get(surfaceId);
    if (!list || list.length === 0) return null;
    // Determine target epoch for this surface at or before targetIdx
    let targetEpoch = 1;
    for (let i = targetIdx; i >= 0; i -= 1) {
      if ((this.events[i].surfaceId ?? 1) === surfaceId) {
        targetEpoch = this.events[i].epoch ?? 1;
        break;
      }
    }
    let lo = 0;
    let hi = list.length - 1;
    let best = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (list[mid].idx <= targetIdx) {
        best = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    while (best >= 0 && list[best].epoch !== targetEpoch) {
      best -= 1;
    }
    return best >= 0 ? list[best] : null;
  }

  stateAtIndex(targetIdx, activeSurfaceId = null) {
    const sid = activeSurfaceId != null && this.surfaceDescriptors.has(activeSurfaceId)
      ? activeSurfaceId
      : this.surfaceIds[0];
    const desc = this.surfaceDescriptors.get(sid);

    if (this.events.length === 0 || targetIdx < 0) {
      return {
        index: -1,
        seq: 0,
        tUs: this.startUs,
        surfaceId: sid,
        epoch: 1,
        mirror: makeEmptySurfaceMirror(desc, 1),
        activeMarks: [],
        recentEvent: null,
        sourcesSeen: [...this.sourcesPresent],
      };
    }

    const clampedIdx = Math.max(0, Math.min(targetIdx, this.events.length - 1));
    const targetEv = this.events[clampedIdx];
    const kf = this._nearestKeyframe(sid, clampedIdx);

    let mirror;
    let startIdx;
    if (kf) {
      mirror = cloneMirrorFromKeyframe(this.events[kf.idx].state);
      startIdx = kf.idx + 1;
    } else {
      mirror = makeEmptySurfaceMirror(desc, 1);
      startIdx = 0;
    }

    for (let i = startIdx; i <= clampedIdx; i += 1) {
      const ev = this.events[i];
      if ((ev.surfaceId ?? 1) === sid) {
        mirror = applyEventToSurfaceMirror(mirror, ev, desc);
      }
    }

    const activeMarks = [];
    for (let i = 0; i <= clampedIdx; i += 1) {
      const e = this.events[i];
      if (e.kind === "mark") {
        const dictEntry = this.markDict.get(`${e.namespace}:${e.code}`);
        activeMarks.push({
          idx: i,
          seq: e.seq,
          tUs: this.eventDisplayUs[i],
          surfaceId: e.surfaceId ?? 1,
          namespace: e.namespace,
          code: e.code,
          request: e.request ?? null,
          label: dictEntry?.label ?? `${e.namespace}.${e.code}`,
        });
      }
    }

    return {
      index: clampedIdx,
      seq: targetEv.seq,
      tUs: this.eventDisplayUs[clampedIdx],
      surfaceId: sid,
      epoch: mirror.epoch,
      mirror,
      activeMarks,
      recentEvent: targetEv,
      sourcesSeen: [...this.sourcesPresent],
    };
  }

  forwardStateAtIndex(targetIdx, activeSurfaceId = null) {
    const sid = activeSurfaceId != null && this.surfaceDescriptors.has(activeSurfaceId)
      ? activeSurfaceId
      : this.surfaceIds[0];
    const desc = this.surfaceDescriptors.get(sid);
    const clampedIdx = Math.max(0, Math.min(targetIdx, this.events.length - 1));
    let mirror = makeEmptySurfaceMirror(desc, 1);
    for (let i = 0; i <= clampedIdx; i += 1) {
      const ev = this.events[i];
      if ((ev.surfaceId ?? 1) === sid) {
        mirror = applyEventToSurfaceMirror(mirror, ev, desc);
      }
    }
    return mirror;
  }
}

export function intersectRect(a, b) {
  if (!a || !b) return null;
  const x1 = Math.max(a[0], b[0]);
  const y1 = Math.max(a[1], b[1]);
  const x2 = Math.min(a[0] + a[2], b[0] + b[2]);
  const y2 = Math.min(a[1] + a[3], b[1] + b[3]);
  if (x2 <= x1 || y2 <= y1) return null;
  return [x1, y1, x2 - x1, y2 - y1];
}

/**
 * Computes screen coordinates, ancestor clip intersection, and explicit inset-based visibility
 * (NO hardcoded `bottom > 120` or `id !== 10` heuristics!).
 */
export function computeLayout(snapshot) {
  const { mirror } = snapshot;
  const vp = mirror.viewport;
  const safeArea = vp.insets?.safeArea || [0, 0, 0, 0];
  const keyboard = vp.insets?.keyboard || [0, 0, 0, 0];
  const effectiveBottom = effectiveBottomInset(vp.insets);
  const keyboardActive = keyboard[2] > 0;
  const safeTop = Math.max(safeArea[0], keyboard[0]);
  const safeLeft = Math.max(safeArea[3], keyboard[3]);
  const safeRight = Math.max(safeArea[1], keyboard[1]);

  const screenRect = [0, 0, vp.w, vp.h];
  const visibleSafeViewport = [
    safeLeft,
    0,
    Math.max(0, vp.w - safeLeft - safeRight),
    Math.max(0, vp.h - effectiveBottom),
  ];

  const items = [];
  const byId = new Map();

  function walk(nodeId, originX, originY, parentClip, depth) {
    if (depth > 128) return;
    const node = mirror.nodes.get(nodeId);
    if (!node) return;

    const [fx, fy, fw, fh] = node.frame;
    const sx = originX + fx;
    const sy = originY + fy;
    const rect = [sx, sy, fw, fh];

    const clippedRect = intersectRect(rect, parentClip);
    const inSafeVp = intersectRect(clippedRect || rect, visibleSafeViewport);
    const isSurfaceRoot = node.kind === "root" || node.roleCode === "surface_root";

    let visibility = "visible";
    if (node.style.hidden || node.style.opacity <= 0) {
      visibility = "hidden";
    } else if (!clippedRect) {
      visibility = "clipped_by_ancestor";
    } else if (keyboardActive && !isSurfaceRoot && sy + fh > vp.h - effectiveBottom + 0.5 && !inSafeVp) {
      visibility = "occluded_by_keyboard";
    } else if (!inSafeVp && !isSurfaceRoot) {
      visibility = "outside_viewport";
    }

    const layoutEntry = {
      id: node.id,
      node,
      depth,
      rect,
      parentClip,
      clippedRect,
      visibility,
      isKeyboardOccluded:
        keyboardActive && !isSurfaceRoot && sy + fh > vp.h - effectiveBottom + 0.5,
    };
    items.push(layoutEntry);
    byId.set(node.id, layoutEntry);

    const clipsChildren = node.style.overflowHidden || node.kind === "scroll";
    const childClip = clipsChildren ? intersectRect(rect, parentClip) : parentClip;
    const [scrollX, scrollY] = node.scrollOffset || [0, 0];
    const nextOriginX = sx - scrollX;
    const nextOriginY = sy - scrollY;

    for (const childId of node.children) {
      walk(childId, nextOriginX, nextOriginY, childClip, depth + 1);
    }
  }

  walk(mirror.root, 0, 0, screenRect, 0);

  return {
    items,
    byId,
    viewport: vp,
    safeAreaBottom: safeArea[2],
    keyboardInsetBottom: keyboard[2],
    effectiveBottomInset: effectiveBottom,
    safeTop,
  };
}

/**
 * Diagnoses transparent-overlay click-swallow incidents by comparing `lastTouch` hit target
 * against `activatedHandler`, underlying interactive buttons at `(x, y)`, and optional
 * L2 `nativeSnapshot` Z-order corroboration!
 */
export function diagnoseClickSwallow(snapshot, layout) {
  const touch = snapshot?.mirror?.lastTouch;
  if (!touch || touch.masked) return null;
  if (touch.activatedHandler != null) return null; // Click actually triggered a handler

  const hitId = touch.target?.nodeId ?? null;
  const hitEntry = hitId != null ? layout.byId.get(hitId) : null;
  if (!hitEntry) return null;

  // Find interactive button/input underneath the touch point that was NOT activated
  const underlyingButtons = layout.items.filter((it) => {
    if (it.id === hitId) return false;
    const n = it.node;
    const isInteractive = n.kind === "button" || n.roleCode === "button" || n.kind === "input";
    if (!isInteractive) return false;
    const [x, y, w, h] = it.rect;
    return w > 0 && h > 0 && touch.x >= x && touch.x <= x + w && touch.y >= y && touch.y <= y + h;
  });

  if (underlyingButtons.length === 0) return null;

  const blockedControl = underlyingButtons[underlyingButtons.length - 1];
  const hitIsOverlay =
    hitEntry &&
    (hitEntry.node.kind === "overlay" ||
      hitEntry.node.roleCode === "overlay" ||
      hitEntry.node.testIdCode?.includes("overlay") ||
      hitEntry.node.style.opacity < 1);

  if (!hitIsOverlay && hitId === blockedControl.id) return null;

  // Check if L2 native snapshot corroborates hit target sitting above blocked control in Z-order
  let l2Corroborated = false;
  let l2HitZ = null;
  let l2BlockedZ = null;
  const snap = snapshot.mirror.nativeSnapshot;
  if (snap && Array.isArray(snap.nodes)) {
    const nHit = snap.nodes.find((n) => (n.linkedNodeId ?? n.linked_node_id) === hitId);
    const nBlk = snap.nodes.find((n) => (n.linkedNodeId ?? n.linked_node_id) === blockedControl.id);
    if (nHit && nBlk && nHit.zOrder > nBlk.zOrder) {
      l2Corroborated = true;
      l2HitZ = nHit.zOrder;
      l2BlockedZ = nBlk.zOrder;
    }
  }

  return {
    intercepted: true,
    x: touch.x,
    y: touch.y,
    hitNodeId: hitId,
    hitTestId: hitEntry?.node?.testIdCode ?? null,
    hitKind: hitEntry?.node?.kind ?? "unknown",
    targetResolution: touch.targetResolution,
    blockedNodeId: blockedControl.id,
    blockedTestId: blockedControl.node.testIdCode ?? null,
    blockedLabel: blockedControl.node.text ?? `#${blockedControl.id}`,
    l2Corroborated,
    l2HitZ,
    l2BlockedZ,
  };
}

export function formatSec(tUs, startUs = 0) {
  const sec = Math.max(0, (tUs - startUs) / 1_000_000);
  return `${sec.toFixed(2)} s`;
}

export function buildDiagnosticSummary(engine, snapshot, selectedNodeId = null) {
  const { trace } = engine;
  const startUs = engine.startUs;
  const nowStr = engine.isOrdinalOnly ? `step #${snapshot.index + 1}` : formatSec(snapshot.tUs, startUs);
  const parts = [];
  parts.push(`NSH Replay v${PROJECT_VERSION} (format v${trace.version}) | Surface #${snapshot.surfaceId} | ${trace.platform} | t=${nowStr}`);

  if (snapshot.mirror.corrupted && snapshot.mirror.activeGap) {
    const g = snapshot.mirror.activeGap;
    parts.push(`证据缺失 (${g.reason}, lost=${g.lost}, seq=${g.seq})，缺口后停止推断。`);
  } else {
    const layout = computeLayout(snapshot);
    const swallow = diagnoseClickSwallow(snapshot, layout);
    if (swallow) {
      parts.push(
        `遮罩吞点击命中 #${swallow.hitNodeId} (${swallow.hitTestId || swallow.hitKind}) 拦截了 #${swallow.blockedNodeId} (${swallow.blockedTestId || swallow.blockedLabel})${swallow.l2Corroborated ? ` [L2 Z=${swallow.l2HitZ}>${swallow.l2BlockedZ} 双证]` : ""}`
      );
    }
    if (layout.keyboardInsetBottom > 0) {
      parts.push(
        `Insets safeArea.bottom=${Math.round(layout.safeAreaBottom)}pt keyboard=${Math.round(layout.keyboardInsetBottom)}pt effective=${Math.round(layout.effectiveBottomInset)}pt`
      );
    }
    if (selectedNodeId != null && layout.byId.has(selectedNodeId)) {
      const entry = layout.byId.get(selectedNodeId);
      const n = entry.node;
      parts.push(
        `节点 #${n.id} (${n.kind}${n.testIdCode ? ` · ${n.testIdCode}` : ""}, gen=${n.gen}) (${Math.round(entry.rect[0])},${Math.round(entry.rect[1])},${Math.round(entry.rect[2])}×${Math.round(entry.rect[3])}pt) ${entry.visibility}`
      );
    }
  }

  parts.push(`来源: ${(snapshot.sourcesSeen || []).join("+")} | 完整性: ${trace.integrity.status}`);
  return parts.join(" | ");
}

const TRAIL_WINDOW_US = 950_000;
const SCROLL_TRAIL_WINDOW_US = 1_100_000;
const TAP_RIPPLE_WINDOW_US = 650_000;

export function computeInteractionOverlay(engine, currentIdx, playClockUs = null, layout = null, activeSurfaceId = null) {
  if (!engine || engine.events.length === 0 || currentIdx < 0) {
    return { cursor: null, trailSegments: [], scrollTrails: [], ripples: [] };
  }
  const sid = activeSurfaceId ?? engine.surfaceIds[0];
  const clampedIdx = Math.max(0, Math.min(currentIdx, engine.events.length - 1));
  const nowUs = playClockUs != null ? Math.max(engine.eventDisplayUs[clampedIdx], playClockUs) : engine.eventDisplayUs[clampedIdx];

  const inGap = engine.gapRanges.some((g) => g.surfaceId === sid && clampedIdx >= g.startIdx && clampedIdx <= g.endIdx);
  if (inGap) {
    return { cursor: null, trailSegments: [], scrollTrails: [], ripples: [] };
  }

  const rawPoints = [];
  let latestAnchor = null;
  const ripples = [];

  for (let i = clampedIdx; i >= 0; i -= 1) {
    const e = engine.events[i];
    if ((e.surfaceId ?? 1) !== sid) continue;
    if (e.kind === "gap") break;
    const tUs = engine.eventDisplayUs[i];
    const ageUs = nowUs - tUs;
    if (e.kind === "touch" || e.kind === "pointer") {
      if (!latestAnchor) {
        latestAnchor = {
          x: e.x,
          y: e.y,
          tUs,
          ageUs,
          kind: e.kind,
          phase: e.phase ?? "start",
          masked: Boolean(e.masked),
          seq: e.seq,
        };
      }
      if (e.kind === "touch" && e.phase === "start" && ageUs >= 0 && ageUs <= TAP_RIPPLE_WINDOW_US) {
        ripples.push({
          x: e.x,
          y: e.y,
          masked: Boolean(e.masked),
          ageUs,
          progress: Math.max(0, Math.min(1, ageUs / TAP_RIPPLE_WINDOW_US)),
          seq: e.seq,
        });
      }
      if (ageUs >= 0 && ageUs <= TRAIL_WINDOW_US) {
        rawPoints.unshift({
          x: e.x,
          y: e.y,
          tUs,
          ageUs,
          phase: e.phase ?? "start",
          masked: Boolean(e.masked),
        });
      }
    }
    if (ageUs > Math.max(TRAIL_WINDOW_US, SCROLL_TRAIL_WINDOW_US) && latestAnchor) break;
  }

  const trailSegments = [];
  let seg = [];
  for (const pt of rawPoints) {
    if (pt.masked) {
      if (seg.length >= 2) trailSegments.push(seg);
      seg = [];
      continue;
    }
    seg.push({ x: pt.x, y: pt.y, phase: pt.phase, alpha: Math.max(0.15, 1 - pt.ageUs / TRAIL_WINDOW_US) });
  }
  if (seg.length >= 2) trailSegments.push(seg);

  const cursor = latestAnchor
    ? {
        x: latestAnchor.x,
        y: latestAnchor.y,
        masked: latestAnchor.masked,
        ageUs: latestAnchor.ageUs,
        active: latestAnchor.ageUs <= 2_500_000,
      }
    : null;

  // Scroll trails for this surface
  const scrollTrails = [];
  const scrollByNode = new Map();
  for (let i = clampedIdx; i >= 0; i -= 1) {
    const e = engine.events[i];
    if ((e.surfaceId ?? 1) !== sid) continue;
    if (e.kind === "gap") break;
    const tUs = engine.eventDisplayUs[i];
    const ageUs = nowUs - tUs;
    if (ageUs > SCROLL_TRAIL_WINDOW_US) break;
    if (e.kind === "scroll") {
      const nid = e.node_id ?? e.nodeId;
      const off = e.offset || [0, 0];
      if (!scrollByNode.has(nid)) scrollByNode.set(nid, []);
      scrollByNode.get(nid).unshift({ x: off[0], y: off[1], tUs, ageUs, final: Boolean(e.final) });
    }
  }

  for (const [nodeId, samples] of scrollByNode.entries()) {
    const entry = layout?.byId?.get(nodeId);
    const rect = entry?.clippedRect || entry?.rect;
    if (!rect || rect[2] < 24 || rect[3] < 24) continue;
    const baseY = samples.length > 1 ? samples[0].y : 0;
    const last = samples[samples.length - 1];
    const dy = last.y - baseY;
    if (Math.abs(dy) < 2) continue;

    const anchorX = Math.max(rect[0] + 28, Math.min(rect[0] + rect[2] - 28, rect[0] + rect[2] * 0.78));
    const midY = rect[1] + rect[3] * 0.52;
    const span = Math.max(46, Math.min(rect[3] * 0.42, Math.abs(dy) * 0.55 + 36));
    const dir = dy >= 0 ? -1 : 1;
    scrollTrails.push({
      nodeId,
      x1: anchorX,
      y1: Math.max(rect[1] + 22, Math.min(rect[1] + rect[3] - 22, midY - dir * span * 0.5)),
      x2: anchorX,
      y2: Math.max(rect[1] + 22, Math.min(rect[1] + rect[3] - 22, midY + dir * span * 0.5)),
      fromY: Math.round(baseY),
      toY: Math.round(last.y),
      direction: dy >= 0 ? "down" : "up",
      alpha: Math.max(0.25, 1 - last.ageUs / SCROLL_TRAIL_WINDOW_US),
      final: last.final,
    });
  }

  return { cursor, trailSegments, scrollTrails, ripples };
}

export function buildTreeOutline(snapshot, layout, options = {}) {
  const filter = options.filter || "all";
  const query = (options.query || "").trim().toLowerCase();
  if (!snapshot?.mirror || !layout) {
    return { rows: [], counts: { all: 0, offscreen: 0, masked: 0, modal_scroll: 0 }, matchCount: 0 };
  }

  const counts = { all: 0, offscreen: 0, masked: 0, modal_scroll: 0 };
  const allRows = [];
  const byId = new Map();

  for (const item of layout.items) {
    const n = item.node;
    const isOffscreen =
      item.visibility === "clipped_by_ancestor" ||
      item.visibility === "occluded_by_keyboard" ||
      item.visibility === "outside_viewport";
    const isMasked =
      n.privacy === "mask_subtree" ||
      Boolean(n.textMasked) ||
      Boolean(n.inputState?.redacted || n.inputState?.secure);
    const isModal = n.kind === "modal" || n.kind === "overlay" || Boolean(n.modalState?.presented);
    const isScroll = n.kind === "scroll" || n.scrollContent != null;

    const badges = [];
    if (isOffscreen) badges.push({ key: "offscreen", label: "视口外", tone: "amber" });
    if (n.kind === "overlay") badges.push({ key: "overlay", label: "遮罩", tone: "red" });
    if (n.inputState?.secure) badges.push({ key: "secure", label: "REDACTED", tone: "purple" });
    else if (isMasked) badges.push({ key: "masked", label: "已遮罩", tone: "purple" });
    if (isScroll) badges.push({ key: "scroll", label: "滚动", tone: "accent" });

    counts.all += 1;
    if (isOffscreen) counts.offscreen += 1;
    if (isMasked) counts.masked += 1;
    if (isModal || isScroll) counts.modal_scroll += 1;

    const filterMatch =
      filter === "all" ||
      (filter === "offscreen" && isOffscreen) ||
      (filter === "masked" && isMasked) ||
      (filter === "modal_scroll" && (isModal || isScroll));

    let queryMatch = true;
    if (query) {
      const hay = [`#${n.id}`, String(n.id), n.kind, n.testIdCode || "", n.roleCode || "", n.text || "", ...badges.map((b) => b.label)]
        .join(" ")
        .toLowerCase();
      queryMatch = hay.includes(query);
    }

    const row = {
      id: n.id,
      parentId: n.parent ?? null,
      depth: item.depth,
      kind: n.kind,
      testIdCode: n.testIdCode,
      privacy: n.privacy,
      rect: item.rect,
      visibility: item.visibility,
      text: n.text,
      hasChildren: Array.isArray(n.children) && n.children.length > 0,
      childrenIds: Array.isArray(n.children) ? [...n.children] : [],
      badges,
      isOffscreen,
      isMasked,
      isModal,
      isScroll,
      matched: filterMatch && queryMatch,
      contextOnly: false,
    };
    allRows.push(row);
    byId.set(n.id, row);
  }

  if (filter === "all" && !query) {
    return { rows: allRows, counts, matchCount: allRows.length };
  }

  const keepIds = new Set();
  let matchCount = 0;
  for (const row of allRows) {
    if (row.matched) {
      matchCount += 1;
      keepIds.add(row.id);
      let pid = row.parentId;
      let hops = 0;
      while (pid != null && hops < 128) {
        keepIds.add(pid);
        pid = byId.get(pid)?.parentId ?? null;
        hops += 1;
      }
    }
  }
  return {
    rows: allRows.filter((r) => keepIds.has(r.id)).map((r) => ({ ...r, contextOnly: !r.matched })),
    counts,
    matchCount,
  };
}

export function buildStandaloneReplayHtml({
  sessionLabel,
  trace,
  formatMeta = null,
  cssText,
  shellHtml,
  runtimeJs,
  theme = "light",
}) {
  const { trace: safeV3 } = validateTrace(trace);
  const safeTrace = JSON.parse(JSON.stringify(safeV3));
  const payload = [
    {
      key: "exported-session",
      label: sessionLabel || safeTrace.title || safeTrace.sessionId || "NSH Replay Session",
      trace: safeTrace,
      formatMeta,
    },
  ];
  const safeJson = JSON.stringify(payload).replace(/<\//g, "<\\/");
  const safeTitle = String(safeTrace.title || `NSH Replay v${PROJECT_VERSION}`).replace(/[<>&"]/g, "");
  const safeTheme = theme === "dark" ? "dark" : "light";
  const safeCss = String(cssText || "").replace(/<\/style/gi, "<\\/style");
  const safeRuntimeJs = String(runtimeJs || "").replace(/<\/script/gi, "<\\/script");

  const closeStyle = "<" + "/style>";
  const closeScript = "<" + "/script>";

  return `<!DOCTYPE html>
<html lang="zh-CN" data-theme="${safeTheme}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; connect-src 'none'; font-src 'none';" />
  <title>NSH Replay v${PROJECT_VERSION} · ${safeTitle}</title>
  <style id="nsh-replay-style">${safeCss}${closeStyle}
</head>
<body>
${shellHtml}
  <div id="toast-msg" class="toast-msg" role="status"></div>
  <script id="nsh-replay-demos">window.__NSH_REPLAY_DEMOS__ = ${safeJson};${closeScript}
  <script id="nsh-replay-runtime" type="module">${safeRuntimeJs}${closeScript}
</body>
</html>
`;
}
