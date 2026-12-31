// Zero-Patch L1 Cross-Platform TSX SDK for nsh-replay v0.0.3 (binary container format_version = 3).
// Works out of the box on macOS, iOS, Android, and Windows with 0 lines changed in NSH.

export const PROTOCOL_VERSION = "3.0";

const SENSITIVE_MARKER_RE =
  /(nsh-replay:mask-subtree|replay-mask-subtree|^sensitive:|password|passcode|secret|otp|pin|vault)/i;

/**
 * Computes effective bottom occlusion inset in logical Points.
 * In NSH, `keyboardOverlap` already includes the bottom safe area — NEVER add them!
 */
export function computeEffectiveBottomInset(safeAreaBottom = 0, keyboardOverlap = 0) {
  const safe = Number.isFinite(safeAreaBottom) ? Math.max(0, safeAreaBottom) : 0;
  const kb = Number.isFinite(keyboardOverlap) ? Math.max(0, keyboardOverlap) : 0;
  return Math.max(safe, kb);
}

/**
 * Classifies a static marker string into `mask_subtree` | `mask_text` | `safe_static`.
 */
export function resolvePrivacyLevel(marker, fallback = "mask_text") {
  if (typeof marker !== "string" || !marker.trim()) return fallback;
  const s = marker.trim();
  if (SENSITIVE_MARKER_RE.test(s)) return "mask_subtree";
  if (/nsh-replay:safe-static|replay-safe-static/i.test(s)) return "safe_static";
  if (/nsh-replay:mask-text|replay-mask-text/i.test(s)) return "mask_text";
  return fallback;
}

/**
 * Creates a multi-surface, zero-patch L1 replay client.
 *
 * Key guarantees:
 * 1. Disabled-state true zero capture overhead: when `enabled === false`,
 *    `buildSurfaceRootProps()` omits `onTouchStartCapture` (`undefined`), avoiding
 *    cross-bridge touch dispatch entirely.
 * 2. Optional `nativeBridge.identify(ref.node ?? ref)` (`NodeRef(pub NodeId) -> u32`)
 *    builds an exact `(surfaceId, nodeId) -> binding` table; gracefully falls back to
 *    pure-TSX geometry/closure correlation when absent.
 * 3. Zero password length leakage: `wrapInput` short-circuits BEFORE reading `value.length`
 *    whenever `secure`, `masked`, `imeComposing`, sensitive marker, or `MaskSubtree` applies,
 *    emitting at most one idempotent `{ redacted: true }` marker per `(surfaceId, epoch, nodeId)`
 *    (zero `charLen`, zero delta, zero keystroke cadence).
 */
export function createReplayClient(options = {}) {
  const {
    enabled: initialEnabled = false,
    nativeBridge = null, // Optional { identify(viewRef): number }
    sink = null, // Optional (event) => void
    nowUs = () => Math.round((typeof performance !== "undefined" ? performance.now() : Date.now()) * 1000),
    maxBufferedEvents = 4096,
    allowlistTestIds = null, // Optional Set<string>
  } = options;

  let enabled = Boolean(initialEnabled);
  let epoch = 1;
  let seq = 0;
  let syntheticNodeSeq = 100_000;

  // Per-surface partitioned state: surfaceId -> Map<nodeId, binding>
  const surfaces = new Map();
  // Tracks `(surfaceId, epoch, nodeId)` already emitted for redacted inputs so typing 1 char vs 64 chars
  // produces byte-identical events!
  const emittedRedactedInputs = new Set();
  const ringBuffer = [];

  function ensureSurface(surfaceId, meta = {}) {
    let s = surfaces.get(surfaceId);
    if (!s) {
      s = {
        surfaceId,
        windowInstance: meta.windowInstance ?? 1,
        spaceId: meta.spaceId ?? surfaceId,
        kind: meta.kind ?? "main_window",
        labelCode: meta.labelCode ?? `surface_${surfaceId}`,
        viewport: {
          w: meta.w ?? 390,
          h: meta.h ?? 844,
          insets: { safeArea: [0, 0, 0, 0], keyboard: [0, 0, 0, 0] },
          scaleFactor: meta.scaleFactor ?? 1,
        },
        nodes: new Map(),
      };
      surfaces.set(surfaceId, s);
    }
    return s;
  }

  function emit(surfaceId, payload, evidence = "observed") {
    if (!enabled) return null;
    const surf = ensureSurface(surfaceId);
    seq += 1;
    const ev = {
      seq,
      surfaceId,
      epoch,
      windowInstance: surf.windowInstance,
      spaceId: surf.spaceId,
      source: "tsx_l1",
      evidence,
      timeKind: "monotonic",
      tUs: nowUs(),
      ...payload,
    };
    if (ringBuffer.length >= maxBufferedEvents) {
      ringBuffer.shift();
    }
    ringBuffer.push(ev);
    if (typeof sink === "function") {
      try {
        sink(ev);
      } catch {
        // Replay sink failures must never disrupt host app behavior.
      }
    }
    return ev;
  }

  function findMaskSubtreeHit(surf, x, y, targetNodeId) {
    if (targetNodeId != null) {
      let cur = surf.nodes.get(targetNodeId);
      const seen = new Set();
      let outerMask = null;
      while (cur && !seen.has(cur.nodeId)) {
        seen.add(cur.nodeId);
        if (cur.privacy === "mask_subtree") outerMask = cur;
        cur = cur.parent != null ? surf.nodes.get(cur.parent) : null;
      }
      if (outerMask) return outerMask;
    }
    for (const node of surf.nodes.values()) {
      if (node.privacy !== "mask_subtree" || !node.frame) continue;
      const [fx, fy, fw, fh] = node.frame;
      if (fw > 0 && fh > 0 && x >= fx && x <= fx + fw && y >= fy && y <= fy + fh) {
        return node;
      }
    }
    return null;
  }

  function inferTargetByGeometry(surf, x, y) {
    let best = null;
    for (const node of surf.nodes.values()) {
      if (!node.frame || node.pointerEvents === "none") continue;
      const [fx, fy, fw, fh] = node.frame;
      if (fw > 0 && fh > 0 && x >= fx && x <= fx + fw && y >= fy && y <= fy + fh) {
        best = node;
      }
    }
    return best;
  }

  function sanitizeTestId(raw) {
    if (typeof raw !== "string" || !raw.trim()) return undefined;
    const t = raw.trim();
    if (t.startsWith("nsh-surface:")) return undefined;
    if (allowlistTestIds && !allowlistTestIds.has(t)) return undefined;
    return t;
  }

  /**
   * Dynamically enables recording: increments epoch and immediately emits a self-contained
   * initial `keyframe` per registered surface from live node metadata.
   */
  function start() {
    if (enabled) return epoch;
    epoch += 1;
    emittedRedactedInputs.clear();
    enabled = true;
    for (const surf of surfaces.values()) {
      const nodesObj = {};
      for (const [nid, entry] of surf.nodes.entries()) {
        nodesObj[String(nid)] = {
          id: entry.nodeId,
          gen: entry.generation,
          kind: entry.viewKind,
          privacy: entry.privacy,
          roleCode: entry.roleCode,
          testIdCode: entry.testIdCode,
          parent: entry.parent ?? undefined,
          frame: entry.frame ?? [0, 0, 0, 0],
        };
      }
      emit(surf.surfaceId, {
        kind: "keyframe",
        throughSeq: seq,
        partial: false,
        missingReasons: ["pre_start_interaction_history_unavailable"],
        state: {
          surfaceId: surf.surfaceId,
          windowInstance: surf.windowInstance,
          spaceId: surf.spaceId,
          root: 0,
          epoch,
          viewport: surf.viewport,
          nodes: nodesObj,
          corrupted: false,
        },
      });
    }
    return epoch;
  }

  function stop() {
    enabled = false;
  }

  /**
   * Returns props for `SurfaceObserverRoot` wrapping an `AppWindow`, `Popup`, or `Modal` root.
   *
   * - ALWAYS emits `testID: "nsh-surface:" + surfaceId` for deterministic native probe matching.
   * - When `enabled === false`, `onTouchStartCapture` is explicitly `undefined` (zero bridge cost!).
   */
  function buildSurfaceRootProps(surfaceId, opts = {}) {
    const surf = ensureSurface(surfaceId, opts);
    const existingCapture = opts.onTouchStartCapture;
    const existingLayout = opts.onLayout;

    const onTouchStartCapture = enabled
      ? (event) => {
          try {
            const ne = event?.nativeEvent ?? event ?? {};
            const rawTarget = typeof ne.target === "number" ? ne.target : null;
            const pageX = Number.isFinite(ne.pageX) ? ne.pageX : 0;
            const pageY = Number.isFinite(ne.pageY) ? ne.pageY : 0;
            const localX = Number.isFinite(ne.locationX) ? ne.locationX : null;
            const localY = Number.isFinite(ne.locationY) ? ne.locationY : null;

            const maskHit = findMaskSubtreeHit(surf, pageX, pageY, rawTarget);
            if (maskHit) {
              const [fx, fy, fw, fh] = maskHit.frame ?? [0, 0, 0, 0];
              emit(surfaceId, {
                kind: "touch",
                phase: "start",
                pointerId: typeof ne.identifier === "number" ? ne.identifier : 1,
                x: Math.round(fx + fw * 0.5),
                y: Math.round(fy + fh * 0.5),
                target: { nodeId: maskHit.nodeId, generation: maskHit.generation },
                targetResolution: "masked_container",
                masked: true,
              });
            } else {
              let target = null;
              let resolution = "unknown";
              let evidence = "unknown";
              if (rawTarget != null && surf.nodes.has(rawTarget)) {
                const entry = surf.nodes.get(rawTarget);
                target = { nodeId: entry.nodeId, generation: entry.generation };
                resolution = "node_ref_exact";
                evidence = "observed";
              } else if (rawTarget != null) {
                target = { nodeId: rawTarget, generation: 0 };
                resolution = "unknown";
                evidence = "unknown";
              } else {
                const geom = inferTargetByGeometry(surf, pageX, pageY);
                if (geom) {
                  target = { nodeId: geom.nodeId, generation: geom.generation };
                  resolution = "geometry_heuristic";
                  evidence = "inferred";
                }
              }

              emit(
                surfaceId,
                {
                  kind: "touch",
                  phase: "start",
                  pointerId: typeof ne.identifier === "number" ? ne.identifier : 1,
                  x: pageX,
                  y: pageY,
                  ...(localX != null && localY != null ? { local: [localX, localY] } : {}),
                  ...(target ? { target } : {}),
                  targetResolution: resolution,
                  masked: false,
                },
                evidence
              );
            }
          } catch {
            // Never interfere with host event handling.
          }
          if (typeof existingCapture === "function") {
            return existingCapture(event);
          }
        }
      : existingCapture; // When disabled and no host listener, this is strictly `undefined`!

    const onLayout = (event) => {
      try {
        const b = event?.bounds ?? event?.nativeEvent?.layout;
        if (b && b.size) {
          surf.viewport = {
            ...surf.viewport,
            w: b.size.width ?? surf.viewport.w,
            h: b.size.height ?? surf.viewport.h,
          };
          emit(surfaceId, { kind: "viewport_insets", viewport: surf.viewport });
        }
      } catch {
        // no-op
      }
      if (typeof existingLayout === "function") {
        return existingLayout(event);
      }
    };

    return {
      testID: `nsh-surface:${surfaceId}`,
      onTouchStartCapture,
      onLayout,
    };
  }

  /**
   * Registers a target view on `surfaceId`.
   * Calls `nativeBridge.identify(ref.node ?? ref)` when available for exact `NodeId` mapping;
   * gracefully falls back to a deterministic synthetic ID + geometry layout when absent.
   */
  function useReplayTarget(surfaceId, spec = {}) {
    const surf = ensureSurface(surfaceId);
    const {
      roleCode = "view",
      testId = null,
      viewKind = "view",
      parent = 0,
      privacy = null,
      pointerEvents = "auto",
      existingRef = null,
      onLayout: existingOnLayout = null,
    } = spec;

    const testIdCode = sanitizeTestId(testId);
    const ownPrivacy = privacy ?? resolvePrivacyLevel(testId ?? roleCode);
    let boundNodeId = null;
    let generation = 1;

    const ref = (viewRef) => {
      if (typeof existingRef === "function") {
        existingRef(viewRef);
      } else if (existingRef && typeof existingRef === "object") {
        existingRef.current = viewRef;
      }

      if (viewRef == null) {
        if (boundNodeId != null) {
          surf.nodes.delete(boundNodeId);
          emit(surfaceId, {
            kind: "unregister_node",
            nodeId: boundNodeId,
            generation,
          });
          boundNodeId = null;
        }
        return;
      }

      const hostView = viewRef.node ?? viewRef;
      let resolvedId = null;
      let usedNativeBridge = false;
      if (nativeBridge && typeof nativeBridge.identify === "function") {
        try {
          const id = nativeBridge.identify(hostView);
          if (typeof id === "number" && Number.isInteger(id) && id >= 0) {
            resolvedId = id;
            usedNativeBridge = true;
          }
        } catch {
          resolvedId = null;
        }
      }
      if (resolvedId == null) {
        syntheticNodeSeq += 1;
        resolvedId = syntheticNodeSeq;
      }

      const prev = surf.nodes.get(resolvedId);
      generation = prev ? prev.generation + 1 : 1;
      boundNodeId = resolvedId;

      const entry = {
        nodeId: resolvedId,
        generation,
        parent,
        viewKind,
        roleCode,
        testIdCode,
        privacy: ownPrivacy,
        pointerEvents,
        frame: prev?.frame ?? [0, 0, 0, 0],
        resolvedViaBridge: usedNativeBridge,
      };
      surf.nodes.set(resolvedId, entry);

      emit(
        surfaceId,
        {
          kind: "register_node",
          nodeId: resolvedId,
          generation,
          parent,
          viewKind,
          roleCode,
          ...(testIdCode ? { testIdCode } : {}),
          privacy: ownPrivacy,
          frame: entry.frame,
          pointerEvents,
        },
        usedNativeBridge ? "observed" : "inferred"
      );
    };

    const onLayout = (layoutEvent) => {
      try {
        const b = layoutEvent?.bounds;
        if (boundNodeId != null && b?.origin && b?.size) {
          const frame = [b.origin.x, b.origin.y, b.size.width, b.size.height];
          const entry = surf.nodes.get(boundNodeId);
          if (entry) entry.frame = frame;
          emit(surfaceId, {
            kind: "update_node",
            nodeId: boundNodeId,
            generation,
            frame,
          });
        }
      } catch {
        // no-op
      }
      if (typeof existingOnLayout === "function") {
        return existingOnLayout(layoutEvent);
      }
    };

    return {
      ref,
      onLayout,
      getNodeRef: () => (boundNodeId != null ? { nodeId: boundNodeId, generation } : null),
    };
  }

  /**
   * Composition-safe Scroll wrapper preserving original handler return values and exceptions.
   */
  function wrapScroll(surfaceId, getNodeRef, originalOnScroll) {
    return (event) => {
      if (enabled) {
        try {
          const ref = typeof getNodeRef === "function" ? getNodeRef() : getNodeRef;
          if (ref && event) {
            emit(surfaceId, {
              kind: "scroll",
              nodeId: ref.nodeId,
              generation: ref.generation ?? 1,
              offset: [event.offset?.x ?? 0, event.offset?.y ?? 0],
              ...(event.size ? { size: [event.size.width ?? 0, event.size.height ?? 0] } : {}),
              ...(event.contentSize
                ? { contentSize: [event.contentSize.width ?? 0, event.contentSize.height ?? 0] }
                : {}),
              zoomScale: Number.isFinite(event.zoomScale) ? event.zoomScale : 1,
              final: Boolean(event.final),
            });
          }
        } catch {
          // no-op
        }
      }
      if (typeof originalOnScroll === "function") {
        return originalOnScroll(event);
      }
    };
  }

  /**
   * Composition-safe Input wrapper with ZERO plaintext and ZERO password-length leakage.
   *
   * Security invariant:
   * - Never forwards `event.value` to the replay sink.
   * - When `secure`, `masked`, `imeComposing`, sensitive marker, or `MaskSubtree` applies,
   *   short-circuits BEFORE reading `event.value.length`, emitting ONLY ONE idempotent
   *   `{ kind: "input_state", redacted: true, secure, imeComposing }` event per
   *   `(surfaceId, epoch, nodeId)` with NO `charLen`, NO delta, NO count, and NO keystroke cadence!
   */
  function wrapInput(surfaceId, getNodeRef, inputOptions, originalOnChange) {
    const {
      secure = false,
      masked = false,
      testId = null,
      privacy = null,
      allowNonSensitiveLen = false,
    } = inputOptions || {};

    return (event) => {
      if (enabled) {
        try {
          const ref = typeof getNodeRef === "function" ? getNodeRef() : getNodeRef;
          if (ref) {
            const isComposing = Boolean(event?.imeComposing ?? event?.isComposing);
            const effPrivacy = privacy ?? resolvePrivacyLevel(testId);
            const isSensitive =
              Boolean(secure) ||
              Boolean(masked) ||
              isComposing ||
              effPrivacy === "mask_subtree";

            const dedupKey = `${surfaceId}:${epoch}:${ref.nodeId}`;

            if (isSensitive || !allowNonSensitiveLen) {
              // Short-circuit BEFORE touching event.value or event.value.length!
              if (!emittedRedactedInputs.has(dedupKey)) {
                emittedRedactedInputs.add(dedupKey);
                emit(surfaceId, {
                  kind: "input_state",
                  nodeId: ref.nodeId,
                  generation: ref.generation ?? 1,
                  redacted: true,
                  secure: Boolean(secure || masked),
                  imeComposing: isComposing,
                });
              }
            } else {
              const len = typeof event?.value === "string" ? Array.from(event.value).length : undefined;
              emit(surfaceId, {
                kind: "input_state",
                nodeId: ref.nodeId,
                generation: ref.generation ?? 1,
                redacted: false,
                secure: false,
                imeComposing: false,
                ...(len != null ? { charLen: len, stateBucket: len === 0 ? "empty" : "non_empty" } : {}),
              });
            }
          }
        } catch {
          // no-op
        }
      }
      if (typeof originalOnChange === "function") {
        return originalOnChange(event);
      }
    };
  }

  /**
   * Records explicit safe-area & keyboard insets without double-adding bottom overlap.
   */
  function recordViewportInsets(surfaceId, viewport) {
    const surf = ensureSurface(surfaceId);
    const safeArea = viewport.safeArea ?? [0, 0, 0, 0];
    const keyboard = viewport.keyboard ?? [0, 0, 0, 0];
    surf.viewport = {
      w: viewport.w ?? surf.viewport.w,
      h: viewport.h ?? surf.viewport.h,
      insets: { safeArea, keyboard },
      scaleFactor: viewport.scaleFactor ?? surf.viewport.scaleFactor,
    };
    const effectiveBottom = computeEffectiveBottomInset(safeArea[2], keyboard[2]);
    emit(surfaceId, {
      kind: "viewport_insets",
      viewport: surf.viewport,
    });
    return effectiveBottom;
  }

  /**
   * Wraps an interactive control's `onPress` to record verified activation vs hit target.
   */
  function wrapPress(surfaceId, getNodeRef, originalOnPress) {
    return (...args) => {
      if (enabled) {
        try {
          const ref = typeof getNodeRef === "function" ? getNodeRef() : getNodeRef;
          if (ref) {
            emit(surfaceId, {
              kind: "activation",
              handlerNode: { nodeId: ref.nodeId, generation: ref.generation ?? 1 },
              action: "press",
            });
          }
        } catch {
          // no-op
        }
      }
      if (typeof originalOnPress === "function") {
        return originalOnPress(...args);
      }
    };
  }

  return {
    isEnabled: () => enabled,
    getEpoch: () => epoch,
    start,
    stop,
    buildSurfaceRootProps,
    useReplayTarget,
    wrapScroll,
    wrapInput,
    wrapPress,
    recordViewportInsets,
    getBufferedEvents: () => ringBuffer.slice(),
    clearBuffer: () => {
      ringBuffer.length = 0;
    },
  };
}

/**
 * Convenience JSX-compatible helper producing the props object for `<View {...SurfaceObserverRootProps(...)}>`.
 */
export function SurfaceObserverRootProps(client, surfaceId, props = {}) {
  return client.buildSurfaceRootProps(surfaceId, props);
}
