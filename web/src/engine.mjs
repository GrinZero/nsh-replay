// Pure offline replay engine for NSH Replay Protocol v2.0.
// Shared by the standalone browser player and Node.js acceptance test suite.

export const PROTOCOL_MAJOR = 2;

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

function checkCoord(val, limit, seq) {
  if (typeof val !== "number" || !Number.isFinite(val) || Math.abs(val) > limit) {
    throw new Error(`Out-of-bounds or non-finite coordinate (${val}) at seq ${seq}`);
  }
}

function validateTreeStructure(parents, maxDepth, seq) {
  let maxDepthSeen = 0;
  for (const id of parents.keys()) {
    let cursor = id;
    let depth = 0;
    const seen = new Set();
    while (cursor != null) {
      if (seen.has(cursor)) {
        throw new Error(`Cycle detected involving node #${cursor} at seq ${seq}`);
      }
      seen.add(cursor);
      depth += 1;
      if (depth > maxDepth) {
        throw new Error(`Tree depth exceeded limit (${depth} > ${maxDepth}) at seq ${seq}`);
      }
      cursor = parents.get(cursor) ?? null;
    }
    if (depth > maxDepthSeen) maxDepthSeen = depth;
  }
  return maxDepthSeen;
}

export function validateTrace(trace, byteLength = null, limits = DEFAULT_IMPORT_LIMITS) {
  if (byteLength != null && byteLength > limits.maxFileBytes) {
    throw new Error(`File exceeds size limit (${byteLength} > ${limits.maxFileBytes} bytes)`);
  }
  if (!trace || typeof trace !== "object") {
    throw new Error("Invalid trace: root must be a JSON object");
  }
  if (trace.major !== PROTOCOL_MAJOR) {
    throw new Error(`Unsupported protocol major version: ${trace.major} (expected ${PROTOCOL_MAJOR})`);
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
  if (!trace.viewport || !Array.isArray(trace.viewport.inset) || trace.viewport.inset.length !== 4) {
    throw new Error("Invalid trace: malformed viewport header");
  }
  checkCoord(trace.viewport.w, limits.maxCoordAbs, 0);
  checkCoord(trace.viewport.h, limits.maxCoordAbs, 0);
  for (const ins of trace.viewport.inset) {
    checkCoord(ins, limits.maxCoordAbs, 0);
  }

  let prevSeq = -1;
  let activeEpoch = 0;
  const parents = new Map([[trace.root, null]]);
  let maxNodesSeen = 1;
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

    if (ev.epoch > activeEpoch) {
      activeEpoch = ev.epoch;
      parents.clear();
      parents.set(trace.root, null);
    }

    if (ev.kind === "commit") {
      if (!Array.isArray(ev.ops)) {
        throw new Error(`Commit event at seq ${ev.seq} missing ops array`);
      }
      for (const op of ev.ops) {
        switch (op.op) {
          case "create":
            if (parents.has(op.id)) {
              throw new Error(`Duplicate create for active node #${op.id} at seq ${ev.seq}`);
            }
            parents.set(op.id, null);
            if (parents.size > limits.maxNodes) {
              throw new Error(`Node count exceeded limit (${parents.size} > ${limits.maxNodes}) at seq ${ev.seq}`);
            }
            if (parents.size > maxNodesSeen) maxNodesSeen = parents.size;
            break;
          case "insert":
            if (op.parent === op.child) {
              throw new Error(`Self-parent cycle on node #${op.child} at seq ${ev.seq}`);
            }
            parents.set(op.child, op.parent);
            break;
          case "remove":
            if (parents.has(op.id)) parents.set(op.id, null);
            break;
          case "delete":
            parents.delete(op.id);
            for (const [nid, pid] of parents.entries()) {
              if (pid === op.id) parents.set(nid, null);
            }
            break;
          case "frame":
            checkCoord(op.x, limits.maxCoordAbs, ev.seq);
            checkCoord(op.y, limits.maxCoordAbs, ev.seq);
            checkCoord(op.w, limits.maxCoordAbs, ev.seq);
            checkCoord(op.h, limits.maxCoordAbs, ev.seq);
            break;
          case "frame_from":
            if (Array.isArray(op.rates)) {
              for (const r of op.rates) checkCoord(r, limits.maxCoordAbs, ev.seq);
            }
            break;
          case "frame_content":
            checkCoord(op.w, limits.maxCoordAbs, ev.seq);
            checkCoord(op.h, limits.maxCoordAbs, ev.seq);
            break;
          case "overflow":
            if (Array.isArray(op.extent)) {
              for (const v of op.extent) checkCoord(v, limits.maxCoordAbs, ev.seq);
            }
            break;
          case "style":
            if (op.bg != null && !isValidColor(op.bg)) {
              throw new Error(`Invalid background color '${op.bg}' at seq ${ev.seq}`);
            }
            if (op.border_color != null && !isValidColor(op.border_color)) {
              throw new Error(`Invalid border color '${op.border_color}' at seq ${ev.seq}`);
            }
            checkCoord(op.radius ?? 0, limits.maxCoordAbs, ev.seq);
            if (typeof op.opacity !== "number" || !Number.isFinite(op.opacity) || op.opacity < 0 || op.opacity > 1) {
              throw new Error(`Invalid opacity ${op.opacity} at seq ${ev.seq}`);
            }
            break;
          case "scroll_content":
            checkCoord(op.w, limits.maxCoordAbs, ev.seq);
            checkCoord(op.h, limits.maxCoordAbs, ev.seq);
            break;
          case "text":
            if (op.style?.color != null && !isValidColor(op.style.color)) {
              throw new Error(`Invalid text color '${op.style.color}' at seq ${ev.seq}`);
            }
            if (op.style?.fontSize != null) {
              checkCoord(op.style.fontSize, limits.maxCoordAbs, ev.seq);
            }
            if (op.style?.lineHeight != null) {
              checkCoord(op.style.lineHeight, limits.maxCoordAbs, ev.seq);
            }
            break;
          case "tree_order":
          case "input":
          case "modal":
          case "placeholder":
            break;
          default:
            throw new Error(`Unknown structural op '${op.op}' at seq ${ev.seq}`);
        }
      }
      const depth = validateTreeStructure(parents, limits.maxTreeDepth, ev.seq);
      if (depth > maxDepthSeen) maxDepthSeen = depth;
    } else if (ev.kind === "tap") {
      checkCoord(ev.x, limits.maxCoordAbs, ev.seq);
      checkCoord(ev.y, limits.maxCoordAbs, ev.seq);
    } else if (ev.kind === "scroll") {
      checkCoord(ev.x, limits.maxCoordAbs, ev.seq);
      checkCoord(ev.y, limits.maxCoordAbs, ev.seq);
    } else if (ev.kind === "viewport") {
      checkCoord(ev.w, limits.maxCoordAbs, ev.seq);
      checkCoord(ev.h, limits.maxCoordAbs, ev.seq);
      if (!Array.isArray(ev.inset) || ev.inset.length !== 4) {
        throw new Error(`Invalid viewport inset at seq ${ev.seq}`);
      }
      for (const ins of ev.inset) checkCoord(ins, limits.maxCoordAbs, ev.seq);
    } else if (ev.kind === "checkpoint") {
      const nodesObj = ev.state?.nodes || {};
      const entries = Object.entries(nodesObj);
      if (entries.length > limits.maxNodes) {
        throw new Error(`Checkpoint node count exceeded limit at seq ${ev.seq}`);
      }
      parents.clear();
      for (const [k, n] of entries) {
        const nid = Number(k);
        for (const c of n.frame || [0, 0, 0, 0]) checkCoord(c, limits.maxCoordAbs, ev.seq);
        if (n.style?.bg != null && !isValidColor(n.style.bg)) {
          throw new Error(`Invalid checkpoint color '${n.style.bg}' at seq ${ev.seq}`);
        }
        parents.set(nid, n.parent ?? null);
      }
      const depth = validateTreeStructure(parents, limits.maxTreeDepth, ev.seq);
      if (depth > maxDepthSeen) maxDepthSeen = depth;
      if (parents.size > maxNodesSeen) maxNodesSeen = parents.size;
    } else if (ev.kind === "gap") {
      gapCount += 1;
    }
  }

  return {
    eventCount: trace.events.length,
    maxNodesSeen,
    maxDepthSeen,
    gapCount,
  };
}

export function lifecycleKey(surface, epoch, id, createdSeq) {
  return `s${surface}:e${epoch}:n${id}:c${createdSeq}`;
}

function makeEmptyMirror(root, epoch, viewport) {
  const nodes = new Map();
  nodes.set(root, {
    id: root,
    gen: 0,
    kind: "root",
    privacy: "mask_text",
    parent: null,
    children: [],
    frame: [0, 0, viewport.w, viewport.h],
    frameFrom: null,
    frameContent: null,
    overflowExtent: null,
    style: {
      bg: null,
      radius: 0,
      opacity: 1,
      overflowHidden: false,
      hidden: false,
      borderColor: null,
      borderWidth: 0,
    },
    text: null,
    textMasked: false,
    textCharLen: 0,
    textStyle: null,
    inputState: null,
    scrollContent: null,
    scrollOffset: [0, 0],
    modalState: null,
    placeholder: null,
    createdSeq: 0,
    lastChangeSeq: 0,
    lastChangeBatch: null,
  });
  return {
    root,
    epoch,
    viewport: { w: viewport.w, h: viewport.h, inset: [...viewport.inset] },
    nodes,
    treeOrder: [root],
    unappliedBatches: [],
    appliedBatches: [],
    nextGen: 1,
    corrupted: false,
    activeGap: null,
  };
}

function cloneMirrorFromCheckpoint(cpState) {
  const nodes = new Map();
  for (const [k, n] of Object.entries(cpState.nodes || {})) {
    const id = Number(k);
    nodes.set(id, {
      id: n.id,
      gen: n.gen ?? 0,
      kind: n.kind,
      privacy: n.privacy,
      parent: n.parent ?? null,
      children: Array.isArray(n.children) ? [...n.children] : [],
      frame: Array.isArray(n.frame) ? [...n.frame] : [0, 0, 0, 0],
      frameFrom: n.frameFrom ? { ...n.frameFrom, rates: [...n.frameFrom.rates] } : null,
      frameContent: n.frameContent ? { ...n.frameContent } : null,
      overflowExtent: Array.isArray(n.overflowExtent) ? [...n.overflowExtent] : null,
      style: {
        bg: n.style?.bg ?? null,
        radius: n.style?.radius ?? 0,
        opacity: n.style?.opacity ?? 1,
        overflowHidden: Boolean(n.style?.overflowHidden),
        hidden: Boolean(n.style?.hidden),
        borderColor: n.style?.borderColor ?? null,
        borderWidth: n.style?.borderWidth ?? 0,
      },
      text: n.text ?? null,
      textMasked: Boolean(n.textMasked),
      textCharLen: n.textCharLen ?? 0,
      textStyle: n.textStyle ? { ...n.textStyle } : null,
      inputState: n.inputState ? { ...n.inputState } : null,
      scrollContent: Array.isArray(n.scrollContent) ? [...n.scrollContent] : null,
      scrollOffset: Array.isArray(n.scrollOffset) ? [...n.scrollOffset] : [0, 0],
      modalState: n.modalState ? { ...n.modalState } : null,
      placeholder: n.placeholder ? { ...n.placeholder } : null,
      createdSeq: n.createdSeq ?? 0,
      lastChangeSeq: n.lastChangeSeq ?? 0,
      lastChangeBatch: n.lastChangeBatch ?? null,
    });
  }
  return {
    root: cpState.root,
    epoch: cpState.epoch,
    viewport: {
      w: cpState.viewport.w,
      h: cpState.viewport.h,
      inset: [...cpState.viewport.inset],
    },
    nodes,
    treeOrder: Array.isArray(cpState.treeOrder) ? [...cpState.treeOrder] : [cpState.root],
    unappliedBatches: Array.isArray(cpState.unappliedBatches) ? [...cpState.unappliedBatches] : [],
    appliedBatches: Array.isArray(cpState.appliedBatches) ? [...cpState.appliedBatches] : [],
    nextGen: cpState.nextGen ?? 1,
    corrupted: Boolean(cpState.corrupted),
    activeGap: null,
  };
}

function applyOpToMirror(mirror, op, seq, batch) {
  switch (op.op) {
    case "create": {
      const gen = op.gen > 0 ? op.gen : mirror.nextGen++;
      if (op.gen >= mirror.nextGen) mirror.nextGen = op.gen + 1;
      mirror.nodes.set(op.id, {
        id: op.id,
        gen,
        kind: op.kind,
        privacy: op.privacy,
        parent: null,
        children: [],
        frame: [0, 0, 0, 0],
        frameFrom: null,
        frameContent: null,
        overflowExtent: null,
        style: {
          bg: null,
          radius: 0,
          opacity: 1,
          overflowHidden: false,
          hidden: false,
          borderColor: null,
          borderWidth: 0,
        },
        text: null,
        textMasked: false,
        textCharLen: 0,
        textStyle: null,
        inputState: null,
        scrollContent: null,
        scrollOffset: [0, 0],
        modalState: null,
        placeholder: null,
        createdSeq: seq,
        lastChangeSeq: seq,
        lastChangeBatch: batch,
      });
      break;
    }
    case "insert": {
      const child = mirror.nodes.get(op.child);
      if (child && child.parent != null) {
        const oldP = mirror.nodes.get(child.parent);
        if (oldP) oldP.children = oldP.children.filter((c) => c !== op.child);
      }
      const parent = mirror.nodes.get(op.parent);
      if (parent) {
        parent.children = parent.children.filter((c) => c !== op.child);
        if (op.before != null) {
          const idx = parent.children.indexOf(op.before);
          if (idx >= 0) parent.children.splice(idx, 0, op.child);
          else parent.children.push(op.child);
        } else {
          parent.children.push(op.child);
        }
        parent.lastChangeSeq = seq;
        parent.lastChangeBatch = batch;
      }
      if (child) {
        child.parent = op.parent;
        child.lastChangeSeq = seq;
        child.lastChangeBatch = batch;
      }
      break;
    }
    case "remove": {
      const node = mirror.nodes.get(op.id);
      if (node && node.parent != null) {
        const p = mirror.nodes.get(node.parent);
        if (p) {
          p.children = p.children.filter((c) => c !== op.id);
          p.lastChangeSeq = seq;
          p.lastChangeBatch = batch;
        }
      }
      if (node) {
        node.parent = null;
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "delete": {
      const removed = mirror.nodes.get(op.id);
      if (removed) {
        if (removed.parent != null) {
          const p = mirror.nodes.get(removed.parent);
          if (p) p.children = p.children.filter((c) => c !== op.id);
        }
        for (const cid of removed.children) {
          const cn = mirror.nodes.get(cid);
          if (cn && cn.parent === op.id) cn.parent = null;
        }
        mirror.nodes.delete(op.id);
      }
      mirror.treeOrder = mirror.treeOrder.filter((n) => n !== op.id);
      break;
    }
    case "frame": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.frame = [op.x, op.y, op.w, op.h];
        node.frameFrom = null;
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "frame_from": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.frameFrom = {
          from: op.from,
          rates: [...op.rates],
          side: op.side ?? null,
        };
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "frame_content": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.frameContent = { resize: op.resize, w: op.w, h: op.h };
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "overflow": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.overflowExtent = Array.isArray(op.extent) ? [...op.extent] : null;
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "tree_order": {
      mirror.treeOrder = [...op.order];
      break;
    }
    case "style": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.style = {
          bg: op.bg ?? null,
          radius: op.radius ?? 0,
          opacity: op.opacity ?? 1,
          overflowHidden: Boolean(op.overflow_hidden),
          hidden: Boolean(op.hidden),
          borderColor: op.border_color ?? null,
          borderWidth: op.border_width ?? 0,
        };
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "text": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.text = op.display;
        node.textMasked = Boolean(op.masked);
        node.textCharLen = op.char_len ?? 0;
        node.textStyle = op.style ? { ...op.style } : null;
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "input": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.inputState = {
          len: op.len ?? 0,
          composing: Boolean(op.composing),
          secure: Boolean(op.secure),
        };
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "scroll_content": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.scrollContent = [op.w, op.h];
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "modal": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.modalState = {
          presented: Boolean(op.presented),
          animation: op.animation,
          presentation: op.presentation,
        };
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
    case "placeholder": {
      const node = mirror.nodes.get(op.id);
      if (node) {
        node.placeholder = { control: op.control, reason: op.reason };
        node.lastChangeSeq = seq;
        node.lastChangeBatch = batch;
      }
      break;
    }
  }
}

function applyEventToMirror(mirror, ev) {
  if (ev.kind === "checkpoint") {
    return cloneMirrorFromCheckpoint(ev.state);
  }
  if (ev.kind === "gap") {
    mirror.corrupted = true;
    mirror.activeGap = {
      reason: ev.reason,
      lost: ev.lost,
      seq: ev.seq,
      tUs: ev.tUs,
    };
    return mirror;
  }
  if (ev.epoch > mirror.epoch) {
    mirror = makeEmptyMirror(mirror.root, ev.epoch, mirror.viewport);
  }
  if (mirror.corrupted) {
    return mirror;
  }

  if (ev.kind === "commit") {
    for (const op of ev.ops) {
      applyOpToMirror(mirror, op, ev.seq, ev.batch);
    }
    if (!mirror.unappliedBatches.includes(ev.batch) && !mirror.appliedBatches.includes(ev.batch)) {
      mirror.unappliedBatches.push(ev.batch);
    }
  } else if (ev.kind === "applied") {
    for (const b of ev.batches) {
      mirror.unappliedBatches = mirror.unappliedBatches.filter((u) => u !== b);
      if (!mirror.appliedBatches.includes(b)) {
        mirror.appliedBatches.push(b);
      }
    }
  } else if (ev.kind === "scroll") {
    const node = mirror.nodes.get(ev.id);
    if (node) {
      node.scrollOffset = [ev.x, ev.y];
      node.lastChangeSeq = ev.seq;
    }
  } else if (ev.kind === "viewport") {
    mirror.viewport = { w: ev.w, h: ev.h, inset: [...ev.inset] };
    const rootNode = mirror.nodes.get(mirror.root);
    if (rootNode) {
      rootNode.frame = [0, 0, ev.w, ev.h];
      rootNode.lastChangeSeq = ev.seq;
    }
  }
  return mirror;
}

export class ReplayEngine {
  constructor(trace, byteLength = null, limits = DEFAULT_IMPORT_LIMITS) {
    this.validation = validateTrace(trace, byteLength, limits);
    this.trace = trace;
    this.events = trace.events;
    this.startUs = trace.timeRange?.startUs ?? (this.events[0]?.tUs ?? 0);
    this.endUs = trace.timeRange?.endUs ?? (this.events[this.events.length - 1]?.tUs ?? this.startUs);
    this.durationUs = Math.max(1, this.endUs - this.startUs);

    this.markDict = new Map();
    for (const entry of trace.markDictionary || []) {
      this.markDict.set(`${entry.namespace}:${entry.code}`, entry);
    }

    this._buildIndices();
  }

  _buildIndices() {
    this.checkpoints = [];
    this.bookmarks = [];
    this.commitIndices = [];
    this.gapRanges = [];
    this.batchStatus = new Map();
    this.requestThreads = new Map();
    // Lifecycle history keyed strictly by (surface, epoch, id, createdSeq)
    // so culled + remounted nodes with the same NodeId never mix history.
    this.lifecycleHistory = new Map();

    const activeCreatedSeq = new Map();
    let activeGapStart = null;
    let currentEpoch = this.events[0]?.epoch ?? 1;

    for (let i = 0; i < this.events.length; i += 1) {
      const ev = this.events[i];
      if (ev.epoch > currentEpoch) {
        if (activeGapStart) {
          this.gapRanges.push({
            ...activeGapStart,
            endIdx: i - 1,
            endUs: this.events[i - 1].tUs,
            nextRecoveryIdx: i,
          });
          activeGapStart = null;
        }
        currentEpoch = ev.epoch;
        activeCreatedSeq.clear();
      }

      if (ev.kind === "checkpoint") {
        this.checkpoints.push({ idx: i, seq: ev.seq, tUs: ev.tUs, epoch: ev.epoch });
        // Sync active createdSeq map from checkpoint
        activeCreatedSeq.clear();
        for (const [k, n] of Object.entries(ev.state?.nodes || {})) {
          activeCreatedSeq.set(Number(k), n.createdSeq ?? 0);
        }
      } else if (ev.kind === "commit") {
        this.commitIndices.push(i);
        this.batchStatus.set(ev.batch, {
          batch: ev.batch,
          commitIdx: i,
          commitSeq: ev.seq,
          commitUs: ev.tUs,
          appliedIdx: null,
          appliedSeq: null,
          appliedUs: null,
        });

        for (const op of ev.ops) {
          const targetId = op.id ?? op.child;
          if (op.op === "create") {
            activeCreatedSeq.set(op.id, ev.seq);
            const key = lifecycleKey(ev.surface, ev.epoch, op.id, ev.seq);
            this.lifecycleHistory.set(key, {
              key,
              surface: ev.surface,
              epoch: ev.epoch,
              id: op.id,
              createdSeq: ev.seq,
              gen: op.gen ?? 0,
              kind: op.kind,
              events: [{ type: "create", idx: i, seq: ev.seq, tUs: ev.tUs, batch: ev.batch }],
            });
          } else if (targetId != null) {
            const cseq = activeCreatedSeq.get(targetId) ?? 0;
            const key = lifecycleKey(ev.surface, ev.epoch, targetId, cseq);
            let hist = this.lifecycleHistory.get(key);
            if (!hist) {
              hist = {
                key,
                surface: ev.surface,
                epoch: ev.epoch,
                id: targetId,
                createdSeq: cseq,
                gen: 0,
                kind: targetId === this.trace.root ? "root" : "view",
                events: [],
              };
              this.lifecycleHistory.set(key, hist);
            }
            const type =
              op.op === "remove" ? "remove" : op.op === "delete" ? "delete" : "modify";
            const last = hist.events[hist.events.length - 1];
            if (!last || last.idx !== i || last.type !== type) {
              hist.events.push({ type, op: op.op, idx: i, seq: ev.seq, tUs: ev.tUs, batch: ev.batch });
            }
            if (op.op === "delete") {
              activeCreatedSeq.delete(targetId);
            }
          }
        }
      } else if (ev.kind === "applied") {
        for (const b of ev.batches) {
          const info = this.batchStatus.get(b);
          if (info && info.appliedIdx == null) {
            info.appliedIdx = i;
            info.appliedSeq = ev.seq;
            info.appliedUs = ev.tUs;
          }
        }
      } else if (ev.kind === "mark") {
        if (ev.code === "bookmark") {
          this.bookmarks.push({ idx: i, seq: ev.seq, tUs: ev.tUs, request: ev.request ?? null });
        }
        if (ev.request != null) {
          if (!this.requestThreads.has(ev.request)) {
            this.requestThreads.set(ev.request, []);
          }
          this.requestThreads.get(ev.request).push({
            idx: i,
            seq: ev.seq,
            tUs: ev.tUs,
            namespace: ev.namespace,
            code: ev.code,
          });
        }
      } else if (ev.kind === "gap" && !activeGapStart) {
        activeGapStart = {
          startIdx: i,
          startUs: ev.tUs,
          seq: ev.seq,
          reason: ev.reason,
          lost: ev.lost,
        };
      }
    }

    if (activeGapStart) {
      const last = this.events[this.events.length - 1];
      this.gapRanges.push({
        ...activeGapStart,
        endIdx: this.events.length - 1,
        endUs: last ? last.tUs : activeGapStart.startUs,
        nextRecoveryIdx: null,
      });
    }
  }

  defaultStartIndex() {
    if (this.bookmarks.length > 0) {
      return this.bookmarks[0].idx;
    }
    return this.events.length > 0 ? 0 : -1;
  }

  indexAtTime(targetUs) {
    if (this.events.length === 0) return -1;
    let lo = 0;
    let hi = this.events.length - 1;
    let best = 0;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (this.events[mid].tUs <= targetUs) {
        best = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    return best;
  }

  // Binary search for the latest checkpoint at or before targetIdx in the same epoch.
  _nearestCheckpoint(targetIdx) {
    if (this.checkpoints.length === 0) return null;
    const targetEpoch = this.events[targetIdx].epoch;
    let lo = 0;
    let hi = this.checkpoints.length - 1;
    let best = -1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (this.checkpoints[mid].idx <= targetIdx) {
        best = mid;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    while (best >= 0 && this.checkpoints[best].epoch !== targetEpoch) {
      best -= 1;
    }
    return best >= 0 ? this.checkpoints[best] : null;
  }

  stateAtIndex(targetIdx) {
    if (this.events.length === 0 || targetIdx < 0) {
      const empty = makeEmptyMirror(this.trace.root, 1, this.trace.viewport);
      return {
        index: -1,
        seq: 0,
        tUs: this.startUs,
        surface: this.trace.surfaceId,
        epoch: 1,
        mirror: empty,
        activeTap: null,
        activeMarks: [],
        recentEvent: null,
        evidence: { committed: false, applied: false, unappliedCount: 0, displayStatus: "unknown" },
      };
    }

    const clampedIdx = Math.max(0, Math.min(targetIdx, this.events.length - 1));
    const targetEv = this.events[clampedIdx];
    const cp = this._nearestCheckpoint(clampedIdx);

    let mirror;
    let startIdx;
    if (cp) {
      mirror = cloneMirrorFromCheckpoint(this.events[cp.idx].state);
      startIdx = cp.idx + 1;
    } else {
      mirror = makeEmptyMirror(this.trace.root, targetEv.epoch, this.trace.viewport);
      startIdx = 0;
    }

    for (let i = startIdx; i <= clampedIdx; i += 1) {
      mirror = applyEventToMirror(mirror, this.events[i]);
    }

    // Recent tap within 450 ms window for ripple animation
    let activeTap = null;
    for (let i = clampedIdx; i >= 0; i -= 1) {
      const e = this.events[i];
      if (targetEv.tUs - e.tUs > 450_000) break;
      if (e.kind === "tap") {
        activeTap = {
          x: e.x,
          y: e.y,
          target: e.target ?? null,
          masked: Boolean(e.masked),
          ageUs: targetEv.tUs - e.tUs,
          seq: e.seq,
        };
        break;
      }
    }

    // All marks up to targetIdx
    const activeMarks = [];
    for (let i = 0; i <= clampedIdx; i += 1) {
      const e = this.events[i];
      if (e.kind === "mark") {
        const dictEntry = this.markDict.get(`${e.namespace}:${e.code}`);
        activeMarks.push({
          idx: i,
          seq: e.seq,
          tUs: e.tUs,
          namespace: e.namespace,
          code: e.code,
          request: e.request ?? null,
          label: dictEntry?.label ?? `${e.namespace}.${e.code}`,
        });
      }
    }

    const committed = mirror.appliedBatches.length > 0 || mirror.unappliedBatches.length > 0;
    const allApplied = committed && mirror.unappliedBatches.length === 0;

    return {
      index: clampedIdx,
      seq: targetEv.seq,
      tUs: targetEv.tUs,
      surface: targetEv.surface,
      epoch: targetEv.epoch,
      mirror,
      activeTap,
      activeMarks,
      recentEvent: targetEv,
      evidence: {
        committed,
        applied: allApplied,
        unappliedCount: mirror.unappliedBatches.length,
        unappliedBatches: [...mirror.unappliedBatches],
        appliedCount: mirror.appliedBatches.length,
        // Never claim on-screen pixels were composited.
        displayStatus: "unknown",
      },
    };
  }

  stateAtTime(targetUs) {
    return this.stateAtIndex(this.indexAtTime(targetUs));
  }

  // Forward-only full playback from index 0 to targetIdx (used as ground truth in A06 seek verification).
  forwardStateAtIndex(targetIdx) {
    const clampedIdx = Math.max(0, Math.min(targetIdx, this.events.length - 1));
    let mirror = makeEmptyMirror(this.trace.root, this.events[0]?.epoch ?? 1, this.trace.viewport);
    for (let i = 0; i <= clampedIdx; i += 1) {
      mirror = applyEventToMirror(mirror, this.events[i]);
    }
    return mirror;
  }

  getNodeLifecycleHistory(surface, epoch, node) {
    if (!node) return null;
    const key = lifecycleKey(surface, epoch, node.id, node.createdSeq);
    return this.lifecycleHistory.get(key) ?? null;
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

// Computes screen coordinates, ancestor clip intersection, and visibility status for every mounted node.
export function computeLayout(snapshot) {
  const { mirror } = snapshot;
  const vp = mirror.viewport;
  const [insTop, insRight, insBottom, insLeft] = vp.inset || [0, 0, 0, 0];
  const screenRect = [0, 0, vp.w, vp.h];
  const visibleSafeViewport = [
    insLeft,
    0,
    Math.max(0, vp.w - insLeft - insRight),
    Math.max(0, vp.h - insBottom),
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

    let visibility = "visible";
    if (node.style.hidden || node.style.opacity <= 0) {
      visibility = "hidden";
    } else if (!clippedRect) {
      visibility = "clipped_by_ancestor";
    } else if (insBottom > 120 && sy + fh > vp.h - insBottom && !inSafeVp) {
      visibility = "occluded_by_keyboard";
    } else if (!inSafeVp) {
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
      isKeyboardOccluded: insBottom > 120 && sy + fh > vp.h - insBottom && node.kind !== "root" && node.id !== 10,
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
    keyboardInsetBottom: insBottom,
    safeTop: insTop,
  };
}

export function formatSec(tUs, startUs = 0) {
  const sec = Math.max(0, (tUs - startUs) / 1_000_000);
  return `${sec.toFixed(2)} s`;
}

// Generates a privacy-safe diagnostic summary (zero sensitive text; only timestamps,
// event categories, anonymous node IDs, visibility, and evidence coverage).
export function buildDiagnosticSummary(engine, snapshot, selectedNodeId = null) {
  const { trace } = engine;
  const startUs = engine.startUs;
  const nowStr = formatSec(snapshot.tUs, startUs);
  const parts = [];
  parts.push(`NSH Replay v${trace.version} | ${trace.platform} | t=${nowStr}`);

  if (snapshot.mirror.corrupted && snapshot.mirror.activeGap) {
    const g = snapshot.mirror.activeGap;
    parts.push(
      `证据缺失 (${g.reason}, lost=${g.lost} ops, seq=${g.seq})，缺口后画面无法推断。`
    );
  } else {
    const layout = computeLayout(snapshot);
    const marks = snapshot.activeMarks;
    const latestMark = marks[marks.length - 1];
    if (latestMark) {
      const reqStr = latestMark.request != null ? ` [req #${latestMark.request}]` : "";
      parts.push(
        `${formatSec(latestMark.tUs, startUs)} 业务标记 ${latestMark.namespace}.${latestMark.code}${reqStr}`
      );
    }

    const focusId = selectedNodeId ?? findMostRelevantNodeId(layout);
    if (focusId != null && layout.byId.has(focusId)) {
      const entry = layout.byId.get(focusId);
      const n = entry.node;
      const visLabel =
        entry.visibility === "clipped_by_ancestor"
          ? "位于父容器裁剪/视口外"
          : entry.visibility === "occluded_by_keyboard"
            ? "被底部键盘遮挡"
            : entry.visibility === "outside_viewport"
              ? "位于视口外"
              : "位于可视区域内";
      const batchStr = n.lastChangeBatch != null ? `批次 #${n.lastChangeBatch}` : "初始挂载";
      parts.push(
        `匿名节点 #${n.id} (${n.kind}, gen=${n.gen}, ${batchStr}) 坐标 (${Math.round(entry.rect[0])}, ${Math.round(entry.rect[1])}, ${Math.round(entry.rect[2])}×${Math.round(entry.rect[3])} pt) ${visLabel}`
      );
    }

    if (layout.keyboardInsetBottom > 120) {
      parts.push(`系统键盘占位 inset.bottom=${Math.round(layout.keyboardInsetBottom)} pt`);
    }

    const evState = snapshot.evidence;
    const appliedText =
      evState.unappliedCount > 0
        ? `平台尚未确认批次 ${evState.unappliedBatches.map((b) => `#${b}`).join(", ")}`
        : "平台已应用";
    parts.push(`证据三态: 引擎已提交 · ${appliedText} · 实际显示未知`);
  }

  parts.push(`完整性: ${trace.integrity.status} (gaps=${trace.integrity.gapCount})`);
  return parts.join(" | ");
}

function findMostRelevantNodeId(layout) {
  // Prefer an offscreen/clipped non-root view (most likely diagnostic target), else latest changed node.
  const offscreen = layout.items.find(
    (it) =>
      it.id !== 1 &&
      (it.visibility === "clipped_by_ancestor" || it.visibility === "occluded_by_keyboard")
  );
  if (offscreen) return offscreen.id;
  let best = null;
  for (const it of layout.items) {
    if (it.id === 1) continue;
    if (!best || it.node.lastChangeSeq > best.node.lastChangeSeq) {
      best = it;
    }
  }
  return best?.id ?? null;
}
