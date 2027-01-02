import {
  DEFAULT_IMPORT_LIMITS,
  EVENT_CATEGORIES,
  ReplayEngine,
  buildDiagnosticSummary,
  buildStandaloneReplayHtml,
  buildTreeOutline,
  computeInteractionOverlay,
  computeLayout,
  diagnoseClickSwallow,
  filterEventIndex,
  formatSec,
  importNshTestTraceText,
} from "./engine.mjs";
import { decodeAnyTraceArrayBuffer, isNshrContainer } from "./zstd.mjs";

const SVG_NS = "http://www.w3.org/2000/svg";
const EVENT_ROW_HEIGHT = 44;
const EVENT_OVERSCAN = 6;

const EVENT_CATEGORY_META = Object.freeze({
  interaction: { label: "交互", short: "INT" },
  structural: { label: "结构", short: "STR" },
  probe: { label: "探针", short: "L2" },
  mark: { label: "标记", short: "MRK" },
  gap: { label: "缺口", short: "GAP" },
});

function el(tag, className = "", text = null) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = String(text);
  return node;
}

function svgEl(tag, attrs = {}) {
  const node = document.createElementNS(SVG_NS, tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v != null) node.setAttribute(k, String(v));
  }
  return node;
}

function clear(node) {
  while (node.firstChild) node.removeChild(node.firstChild);
}

function formatBytes(n) {
  if (n == null || !Number.isFinite(n)) return "";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

function cssColorFromHex8(hex) {
  if (!hex || typeof hex !== "string") return "transparent";
  if (hex.length === 9 && hex.startsWith("#")) {
    const r = parseInt(hex.slice(1, 3), 16);
    const g = parseInt(hex.slice(3, 5), 16);
    const b = parseInt(hex.slice(5, 7), 16);
    const a = parseInt(hex.slice(7, 9), 16) / 255;
    return `rgba(${r}, ${g}, ${b}, ${a.toFixed(3)})`;
  }
  return hex;
}

function sanitizeFilename(raw) {
  return String(raw || "session")
    .replace(/[^a-zA-Z0-9._-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64) || "session";
}

function sourceBadgeInfo(source) {
  switch (source) {
    case "tsx_l1":
      return { label: "TSX L1", cls: "pill pill-source-l1" };
    case "native_probe_l2":
      return { label: "Native Probe L2", cls: "pill pill-source-l2" };
    case "trace_model_l3":
      return { label: "Dev Trace L3", cls: "pill pill-source-l3" };
    case "legacy_v2":
      return { label: "Legacy v2", cls: "pill pill-source-legacy" };
    default:
      return { label: String(source || "unknown"), cls: "pill pill-unknown" };
  }
}

function surfaceKindLabel(kind) {
  switch (kind) {
    case "main_window":
      return "主窗口";
    case "floating_panel":
      return "悬浮面板";
    case "popup":
      return "弹层";
    case "modal":
      return "模态框";
    case "trace_virtual":
      return "Trace 虚拟窗";
    default:
      return kind || "窗口";
  }
}

class ReplayApp {
  constructor() {
    const shellNode = document.querySelector(".app-shell");
    this.pristineShellHtml = shellNode ? shellNode.outerHTML : "";

    this.sessions = new Map();
    this.activeSessionKey = null;
    this.engine = null;
    this.activeFormatMeta = null;
    this.activeSurfaceId = 1;
    this.currentIdx = 0;
    this.selectedNodeId = null;
    this.zoom = 0.72;
    this.showWireframe = false;
    this.showClipBoxes = false;
    this.showOffscreenGhosts = false;
    this.showTrails = true;
    this.activeInspectorTab = "inspector";
    this.treeFilter = "all";
    this.treeQuery = "";
    this.collapsedNodes = new Set();
    this.eventsQuery = "";
    this.eventsFilterCategories = new Set();
    this.eventsFilterSources = new Set();
    this.eventsFilterSurfaces = new Set();
    this.eventsAutoFollow = true;
    this.filteredEvents = [];
    this._eventsRenderVersion = 0;
    this._eventsRenderedState = null;
    this._eventsScrollRaf = null;
    this.treeDom = null;
    this.skipInactive = true;
    this.speed = 1;
    this.playing = false;
    this.rafId = null;
    this.lastFrameTs = 0;
    this.playClockUs = 0;

    this.dom = {
      root: document.documentElement,
      sessionSelect: document.getElementById("session-select"),
      fileInput: document.getElementById("file-input"),
      btnImport: document.getElementById("btn-import"),
      btnClear: document.getElementById("btn-clear"),
      btnExportHtml: document.getElementById("btn-export-html"),
      btnCopySummary: document.getElementById("btn-copy-summary"),
      btnTheme: document.getElementById("btn-theme"),
      metaStrip: document.getElementById("meta-strip"),
      errorBanner: document.getElementById("error-banner"),
      surfaceSwitcher: document.getElementById("surface-switcher"),
      stageSourceBadges: document.getElementById("stage-source-badges"),
      stageViewport: document.getElementById("stage-viewport"),
      deviceWrap: document.getElementById("device-wrap"),
      offscreenCallout: document.getElementById("offscreen-callout"),
      stageEvidencePill: document.getElementById("stage-evidence-pill"),
      btnZoomOut: document.getElementById("btn-zoom-out"),
      btnZoomReset: document.getElementById("btn-zoom-reset"),
      btnZoomIn: document.getElementById("btn-zoom-in"),
      btnWireframe: document.getElementById("btn-wireframe"),
      btnClipBoxes: document.getElementById("btn-clip-boxes"),
      btnOffscreenGhosts: document.getElementById("btn-offscreen-ghosts"),
      btnTrails: document.getElementById("btn-trails"),
      tabInspector: document.getElementById("tab-inspector"),
      tabTree: document.getElementById("tab-tree"),
      tabEvents: document.getElementById("tab-events"),
      treeCountBadge: document.getElementById("tree-count-badge"),
      eventsCountBadge: document.getElementById("events-count-badge"),
      inspectorScroll: document.getElementById("inspector-scroll"),
      eventsPane: document.getElementById("events-pane"),
      btnPlay: document.getElementById("btn-play"),
      btnSpeed05: document.getElementById("btn-speed-05"),
      btnSpeed1: document.getElementById("btn-speed-1"),
      btnSpeed2: document.getElementById("btn-speed-2"),
      btnSkipInactive: document.getElementById("btn-skip-inactive"),
      btnPrevBatch: document.getElementById("btn-prev-batch"),
      btnNextBatch: document.getElementById("btn-next-batch"),
      btnBookmarkJump: document.getElementById("btn-bookmark-jump"),
      timeReadout: document.getElementById("time-readout"),
      timeSub: document.getElementById("time-sub"),
      trackInteraction: document.getElementById("track-interaction"),
      trackCommit: document.getElementById("track-commit"),
      trackMark: document.getElementById("track-mark"),
      tracksWrap: document.getElementById("tracks-wrap"),
      playheadLine: document.getElementById("playhead-line"),
      toast: document.getElementById("toast-msg"),
    };

    this._syncThemeButtonLabel();
    this._initEventsPane();
    this._bindEvents();
    this._loadEmbeddedDemos();
  }

  _syncThemeButtonLabel() {
    const cur = this.dom.root.getAttribute("data-theme") || "light";
    this.dom.btnTheme.textContent = cur === "dark" ? "浅色模式" : "深色模式";
  }

  _showToast(message) {
    this.dom.toast.textContent = message;
    this.dom.toast.classList.add("is-visible");
    clearTimeout(this._toastTimer);
    this._toastTimer = setTimeout(() => {
      this.dom.toast.classList.remove("is-visible");
    }, 2400);
  }

  _showError(message) {
    if (!message) {
      this.dom.errorBanner.classList.remove("is-visible");
      this.dom.errorBanner.textContent = "";
      return;
    }
    this.dom.errorBanner.textContent = message;
    this.dom.errorBanner.classList.add("is-visible");
  }

  _bindEvents() {
    this.dom.btnTheme.addEventListener("click", () => {
      const next = this.dom.root.getAttribute("data-theme") === "dark" ? "light" : "dark";
      this.dom.root.setAttribute("data-theme", next);
      this._syncThemeButtonLabel();
    });

    this.dom.btnImport.addEventListener("click", () => this.dom.fileInput.click());
    this.dom.fileInput.addEventListener("change", async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      try {
        const buf = await file.arrayBuffer();
        const bytes = new Uint8Array(buf);
        const key = `local:${file.name}`;
        if (!isNshrContainer(bytes) && (file.name.endsWith(".trace") || file.name.endsWith(".txt"))) {
          const text = new TextDecoder("utf-8").decode(bytes);
          const v3 = importNshTestTraceText(text, "browser-local");
          this.loadTraceObject(key, `${file.name} (Dev Trace L3)`, v3, bytes.length, {
            format: "trace_l3",
            compressedBytes: bytes.length,
            uncompressedBytes: bytes.length,
            ratio: 1,
            savingsPct: 0,
            decodeMs: 0,
          });
          this._showToast(`已首层脱敏导入 ${file.name} (Dev Trace L3)`);
        } else {
          const decoded = decodeAnyTraceArrayBuffer(bytes, DEFAULT_IMPORT_LIMITS.maxFileBytes);
          this.loadTraceObject(
            key,
            file.name,
            decoded.trace,
            decoded.formatMeta.uncompressedBytes,
            decoded.formatMeta
          );
          if (decoded.formatMeta.format === "nshrec.zst") {
            this._showToast(
              `已离线解压 ${file.name} (${formatBytes(decoded.formatMeta.compressedBytes)} → ${formatBytes(decoded.formatMeta.uncompressedBytes)}, ${decoded.formatMeta.ratio.toFixed(1)}×)`
            );
          } else {
            this._showToast(`已导入 ${file.name}`);
          }
        }
      } catch (err) {
        this._showError(`导入被拒绝：${err?.message || String(err)}`);
      } finally {
        this.dom.fileInput.value = "";
      }
    });

    this.dom.sessionSelect.addEventListener("change", () => {
      const key = this.dom.sessionSelect.value;
      const entry = this.sessions.get(key);
      if (entry) {
        this.activateSession(key);
      }
    });

    this.dom.btnClear.addEventListener("click", () => {
      this.stopPlayback();
      this.engine = null;
      this.activeSessionKey = null;
      this.selectedNodeId = null;
      this.eventsQuery = "";
      this.eventsFilterCategories.clear();
      this.eventsFilterSources.clear();
      this.eventsFilterSurfaces.clear();
      if (this.eventsDom?.searchInput) this.eventsDom.searchInput.value = "";
      this.collapsedNodes.clear();
      this._showError(null);
      this._rebuildEventsFilterControls();
      this._recomputeFilteredEvents();
      this._renderAll();
      this._renderTracks();
    });

    this.dom.btnExportHtml.addEventListener("click", () => this.exportStandaloneHtml());
    this.dom.btnCopySummary.addEventListener("click", () => this.copyDiagnosticSummary());

    this.dom.btnZoomOut.addEventListener("click", () => this.setZoom(this.zoom - 0.1));
    this.dom.btnZoomIn.addEventListener("click", () => this.setZoom(this.zoom + 0.1));
    this.dom.btnZoomReset.addEventListener("click", () => this.setZoom(0.72));

    this.dom.btnWireframe.addEventListener("click", () => {
      this.showWireframe = !this.showWireframe;
      this.dom.btnWireframe.classList.toggle("btn-active", this.showWireframe);
      this._renderCanvas();
    });
    this.dom.btnClipBoxes.addEventListener("click", () => {
      this.showClipBoxes = !this.showClipBoxes;
      this.dom.btnClipBoxes.classList.toggle("btn-active", this.showClipBoxes);
      this._renderCanvas();
    });
    this.dom.btnOffscreenGhosts.addEventListener("click", () => {
      this.showOffscreenGhosts = !this.showOffscreenGhosts;
      this.dom.btnOffscreenGhosts.classList.toggle("btn-active", this.showOffscreenGhosts);
      this._renderCanvas();
    });
    this.dom.btnTrails.addEventListener("click", () => {
      this.showTrails = !this.showTrails;
      this.dom.btnTrails.classList.toggle("btn-active", this.showTrails);
      this._renderCanvas();
    });

    this.dom.tabInspector.addEventListener("click", () => this.setInspectorTab("inspector"));
    this.dom.tabTree.addEventListener("click", () => this.setInspectorTab("tree"));
    this.dom.tabEvents.addEventListener("click", () => this.setInspectorTab("events"));
    window.addEventListener("resize", () => {
      if (this.activeInspectorTab === "events") {
        this._renderEventsVirtualSlice(true);
      }
    });

    this.dom.btnPlay.addEventListener("click", () => {
      if (this.playing) this.stopPlayback();
      else this.startPlayback();
    });

    const bindSpeed = (btn, val) => {
      btn.addEventListener("click", () => {
        this.speed = val;
        [this.dom.btnSpeed05, this.dom.btnSpeed1, this.dom.btnSpeed2].forEach((b) =>
          b.classList.remove("btn-active")
        );
        btn.classList.add("btn-active");
      });
    };
    bindSpeed(this.dom.btnSpeed05, 0.5);
    bindSpeed(this.dom.btnSpeed1, 1);
    bindSpeed(this.dom.btnSpeed2, 2);

    this.dom.btnSkipInactive.addEventListener("click", () => {
      this.skipInactive = !this.skipInactive;
      this.dom.btnSkipInactive.classList.toggle("btn-active", this.skipInactive);
    });

    this.dom.btnPrevBatch.addEventListener("click", () => this.stepStructural(-1));
    this.dom.btnNextBatch.addEventListener("click", () => this.stepStructural(1));
    this.dom.btnBookmarkJump.addEventListener("click", () => this.jumpNextBookmark());

    // Timeline scrubbing
    let scrubbing = false;
    const scrubAt = (clientX) => {
      if (!this.engine) return;
      const rect = this.dom.tracksWrap.getBoundingClientRect();
      const laneLeft = rect.left + 96;
      const laneW = Math.max(1, rect.width - 108);
      const frac = Math.max(0, Math.min(1, (clientX - laneLeft) / laneW));
      const targetUs = this.engine.startUs + frac * this.engine.durationUs;
      this.seekToIndex(this.engine.indexAtTime(targetUs));
    };
    this.dom.tracksWrap.addEventListener("pointerdown", (e) => {
      if (!this.engine) return;
      this.stopPlayback();
      scrubbing = true;
      scrubAt(e.clientX);
    });
    window.addEventListener("pointermove", (e) => {
      if (scrubbing) scrubAt(e.clientX);
    });
    window.addEventListener("pointerup", () => {
      scrubbing = false;
    });
  }

  _loadEmbeddedDemos() {
    const demos = Array.isArray(window.__NSH_REPLAY_DEMOS__) ? window.__NSH_REPLAY_DEMOS__ : [];
    for (const d of demos) {
      try {
        const engine = new ReplayEngine(d.trace);
        this.sessions.set(d.key, {
          key: d.key,
          label: d.label,
          engine,
          formatMeta: d.formatMeta || null,
        });
      } catch (err) {
        console.error("Failed loading embedded demo:", d.key, err);
      }
    }
    this._syncSessionSelect();
    const firstKey = this.sessions.keys().next().value;
    if (firstKey) {
      this.activateSession(firstKey);
    }
  }

  _syncSessionSelect() {
    clear(this.dom.sessionSelect);
    for (const [key, entry] of this.sessions.entries()) {
      const opt = el("option", "", entry.label);
      opt.value = key;
      if (key === this.activeSessionKey) opt.selected = true;
      this.dom.sessionSelect.appendChild(opt);
    }
  }

  loadTraceObject(key, label, rawTrace, byteLength = null, formatMeta = null) {
    this._showError(null);
    const engine = new ReplayEngine(rawTrace, byteLength, DEFAULT_IMPORT_LIMITS);
    this.sessions.set(key, { key, label, engine, formatMeta });
    this._syncSessionSelect();
    this.activateSession(key);
  }

  activateSession(key) {
    const entry = this.sessions.get(key);
    if (!entry) return;
    this.stopPlayback();
    this._showError(null);
    this.activeSessionKey = key;
    this.engine = entry.engine;
    this.activeFormatMeta = entry.formatMeta;
    this.activeSurfaceId = this.engine.surfaceIds[0] ?? 1;
    this.selectedNodeId = null;
    this.collapsedNodes.clear();
    this.dom.sessionSelect.value = key;

    // Auto-pick comfortable zoom based on active surface dimensions
    const vp = this.engine.surfaceDescriptors.get(this.activeSurfaceId)?.viewport;
    if (vp && vp.h <= 340) this.zoom = 1.05;
    else if (vp && vp.w >= 500) this.zoom = 0.68;
    else this.zoom = 0.72;

    this.currentIdx = this.engine.defaultStartIndex();
    this.playClockUs = this.engine.eventDisplayUs[this.currentIdx] ?? this.engine.startUs;
    this.eventsQuery = "";
    this.eventsFilterCategories.clear();
    this.eventsFilterSources.clear();
    this.eventsFilterSurfaces.clear();
    if (this.eventsDom?.searchInput) this.eventsDom.searchInput.value = "";
    if (this.eventsDom?.viewport) this.eventsDom.viewport.scrollTop = 0;
    this._rebuildEventsFilterControls();
    this._recomputeFilteredEvents();
    this._renderTracks();
    this._renderAll();
  }

  selectSurface(surfaceId) {
    if (!this.engine || !this.engine.surfaceDescriptors.has(surfaceId)) return;
    this.activeSurfaceId = surfaceId;
    this.selectedNodeId = null;
    this.collapsedNodes.clear();
    const vp = this.engine.surfaceDescriptors.get(surfaceId)?.viewport;
    if (vp && vp.h <= 340) this.zoom = 1.05;
    else if (vp && vp.w >= 500) this.zoom = 0.68;
    else this.zoom = 0.72;
    this._renderAll();
  }

  setZoom(val) {
    this.zoom = Math.max(0.35, Math.min(1.8, Math.round(val * 100) / 100));
    this._renderCanvas();
  }

  setInspectorTab(tab) {
    this.activeInspectorTab = tab;
    this.dom.tabInspector.classList.toggle("is-active", tab === "inspector");
    this.dom.tabTree.classList.toggle("is-active", tab === "tree");
    this.dom.tabEvents.classList.toggle("is-active", tab === "events");
    this.dom.tabInspector.setAttribute("aria-selected", String(tab === "inspector"));
    this.dom.tabTree.setAttribute("aria-selected", String(tab === "tree"));
    this.dom.tabEvents.setAttribute("aria-selected", String(tab === "events"));
    this.dom.inspectorScroll.classList.toggle("is-tree-mode", tab === "tree");

    const isEvents = tab === "events";
    this.dom.inspectorScroll.hidden = isEvents;
    this.dom.eventsPane.hidden = !isEvents;

    if (isEvents) {
      this._renderEventsVirtualSlice(true);
      if (this.eventsAutoFollow) {
        this._scrollActiveEventIntoView();
      }
    } else {
      this._renderInspector();
    }
  }

  selectNode(nodeId) {
    this.selectedNodeId = nodeId;
    this._renderCanvas();
    this._renderInspector();
  }

  seekToIndex(idx) {
    if (!this.engine || this.engine.events.length === 0) return;
    this.currentIdx = Math.max(0, Math.min(idx, this.engine.events.length - 1));
    this.playClockUs = this.engine.eventDisplayUs[this.currentIdx] ?? this.engine.startUs;
    this._renderAll();
  }

  stepStructural(delta) {
    if (!this.engine) return;
    this.stopPlayback();
    const list = this.engine.structuralIndices;
    if (list.length === 0) {
      this.seekToIndex(this.currentIdx + delta);
      return;
    }
    if (delta > 0) {
      const next = list.find((i) => i > this.currentIdx);
      this.seekToIndex(next != null ? next : this.engine.events.length - 1);
    } else {
      let prev = 0;
      for (const i of list) {
        if (i < this.currentIdx) prev = i;
        else break;
      }
      this.seekToIndex(prev);
    }
  }

  jumpNextBookmark() {
    if (!this.engine || this.engine.bookmarks.length === 0) {
      this._showToast("当前会话无问题标记");
      return;
    }
    this.stopPlayback();
    const next = this.engine.bookmarks.find((b) => b.idx > this.currentIdx) || this.engine.bookmarks[0];
    this.seekToIndex(next.idx);
    this._showToast(`已定位至问题标记 (${formatSec(next.tUs, this.engine.startUs)})`);
  }

  startPlayback() {
    if (!this.engine || this.engine.events.length === 0) return;
    if (this.currentIdx >= this.engine.events.length - 1) {
      this.currentIdx = 0;
      this.playClockUs = this.engine.startUs;
    }
    this.playing = true;
    this.lastFrameTs = performance.now();
    this.dom.btnPlay.textContent = "暂停";
    this.dom.btnPlay.classList.add("btn-active");

    const tick = (now) => {
      if (!this.playing || !this.engine) return;
      const dtMs = Math.min(100, now - this.lastFrameTs);
      this.lastFrameTs = now;
      this.playClockUs += dtMs * 1000 * this.speed;

      if (this.skipInactive) {
        const nextUs = this.engine.eventDisplayUs[this.currentIdx + 1];
        if (nextUs != null && nextUs - this.playClockUs > 650_000) {
          this.playClockUs = nextUs - 120_000;
        }
      }

      const nextIdx = this.engine.indexAtTime(this.playClockUs);
      if (nextIdx !== this.currentIdx) {
        this.currentIdx = nextIdx;
        this._renderAll();
      } else {
        if (this.showTrails) this._renderCanvas();
        this._updatePlayhead();
      }

      if (this.currentIdx >= this.engine.events.length - 1) {
        this.stopPlayback();
        return;
      }
      this.rafId = requestAnimationFrame(tick);
    };
    this.rafId = requestAnimationFrame(tick);
  }

  stopPlayback() {
    this.playing = false;
    if (this.rafId != null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    this.dom.btnPlay.textContent = "播放";
    this.dom.btnPlay.classList.remove("btn-active");
  }

  copyDiagnosticSummary() {
    if (!this.engine) return;
    const snap = this.engine.stateAtIndex(this.currentIdx, this.activeSurfaceId);
    const summary = buildDiagnosticSummary(this.engine, snap, this.selectedNodeId);
    this.dom.btnCopySummary.setAttribute("data-last-summary", summary);
    if (navigator.clipboard?.writeText) {
      navigator.clipboard.writeText(summary).catch(() => {});
    }
    this._showToast("已复制脱敏诊断摘要");
  }

  exportStandaloneHtml() {
    if (!this.engine) return;
    const entry = this.sessions.get(this.activeSessionKey);
    const cssText = document.getElementById("nsh-replay-style")?.textContent || "";
    const runtimeJs = document.getElementById("nsh-replay-runtime")?.textContent || "";
    const theme = this.dom.root.getAttribute("data-theme") || "light";
    const html = buildStandaloneReplayHtml({
      sessionLabel: entry?.label || this.engine.trace.title,
      trace: this.engine.trace,
      formatMeta: this.activeFormatMeta,
      cssText,
      shellHtml: this.pristineShellHtml,
      runtimeJs,
      theme,
    });
    const blob = new Blob([html], { type: "text/html;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${sanitizeFilename(this.engine.trace.sessionId)}.replay.html`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    this._showToast("已导出 100% 离线独立回放包 (.html)");
  }

  _renderAll() {
    this._renderMetaStrip();
    this._renderSurfaceSwitcher();
    this._renderCanvas();
    this._renderInspector();
    this._updatePlayhead();
  }

  _renderMetaStrip() {
    clear(this.dom.metaStrip);
    if (!this.engine) {
      this.dom.metaStrip.appendChild(el("span", "pill", "未加载会话"));
      return;
    }
    const t = this.engine.trace;
    const appPill = el("span", "pill pill-truncate", t.appVersion);
    appPill.title = `${t.appVersion} · ${t.platform}`;
    this.dom.metaStrip.appendChild(appPill);

    // Explicit source badges (TSX L1 / Native Probe L2 / Dev Trace L3 / Legacy v2)
    for (const src of this.engine.sourcesPresent) {
      const info = sourceBadgeInfo(src);
      this.dom.metaStrip.appendChild(el("span", info.cls, info.label));
    }

    const fm = this.activeFormatMeta;
    if (fm && fm.format === "nshrec.zst") {
      const p = el(
        "span",
        "pill pill-mono pill-purple",
        `.nshrec.zst · ${formatBytes(fm.compressedBytes)} (${fm.ratio.toFixed(1)}×)`
      );
      p.id = "meta-format-pill";
      this.dom.metaStrip.appendChild(p);
    } else if (fm && fm.compressedBytes != null && fm.ratio > 1.05) {
      const p = el(
        "span",
        "pill pill-mono",
        `Zstd ${formatBytes(fm.compressedBytes)} (${fm.ratio.toFixed(1)}×)`
      );
      p.id = "meta-format-pill";
      this.dom.metaStrip.appendChild(p);
    } else {
      const p = el("span", "pill pill-mono", `format v${t.version}`);
      p.id = "meta-format-pill";
      this.dom.metaStrip.appendChild(p);
    }

    const status = t.integrity.status;
    this.dom.metaStrip.appendChild(
      el(
        "span",
        `pill ${status === "complete" ? "pill-green" : "pill-amber"}`,
        status === "complete" ? "完整会话" : `含缺口 (${t.integrity.gapCount})`
      )
    );
  }

  _renderSurfaceSwitcher() {
    clear(this.dom.surfaceSwitcher);
    if (!this.engine) {
      this.dom.surfaceSwitcher.style.display = "none";
      return;
    }
    this.dom.surfaceSwitcher.style.display = "flex";
    for (const sid of this.engine.surfaceIds) {
      const desc = this.engine.surfaceDescriptors.get(sid);
      const btn = el("button", `surface-tab${sid === this.activeSurfaceId ? " is-active" : ""}`);
      btn.type = "button";
      btn.setAttribute("role", "tab");
      btn.setAttribute("aria-selected", String(sid === this.activeSurfaceId));
      btn.dataset.surfaceId = String(sid);
      btn.appendChild(
        el("span", "", `Surface #${sid} · ${surfaceKindLabel(desc?.kind)} (${desc?.labelCode || "window"})`)
      );
      btn.appendChild(
        el(
          "span",
          "surface-tab-meta",
          `${Math.round(desc?.viewport?.w || 0)}×${Math.round(desc?.viewport?.h || 0)} pt`
        )
      );
      btn.addEventListener("click", () => this.selectSurface(sid));
      this.dom.surfaceSwitcher.appendChild(btn);
    }
  }

  _renderInteractionOverlay(screen, vp, layout) {
    const overlay = computeInteractionOverlay(
      this.engine,
      this.currentIdx,
      this.playClockUs,
      layout,
      this.activeSurfaceId
    );
    if (
      !overlay.cursor &&
      overlay.trailSegments.length === 0 &&
      overlay.scrollTrails.length === 0 &&
      overlay.ripples.length === 0
    ) {
      return;
    }

    const svg = svgEl("svg", {
      class: "trail-svg",
      viewBox: `0 0 ${vp.w} ${vp.h}`,
      width: vp.w,
      height: vp.h,
    });

    const defs = svgEl("defs");
    const filter = svgEl("filter", { id: "nsh-cursor-shadow", x: "-40%", y: "-40%", width: "180%", height: "180%" });
    filter.appendChild(
      svgEl("feDropShadow", { dx: "0", dy: "1.5", stdDeviation: "2", "flood-color": "#020617", "flood-opacity": "0.45" })
    );
    defs.appendChild(filter);
    svg.appendChild(defs);

    overlay.trailSegments.forEach((seg, segIdx) => {
      for (let i = 1; i < seg.length; i += 1) {
        const a = seg[i - 1];
        const b = seg[i];
        const progress = i / (seg.length - 1);
        svg.appendChild(
          svgEl("line", {
            x1: a.x.toFixed(1),
            y1: a.y.toFixed(1),
            x2: b.x.toFixed(1),
            y2: b.y.toFixed(1),
            stroke: b.phase === "scroll" ? "#818cf8" : "#38bdf8",
            "stroke-width": (1.8 + 2.6 * progress).toFixed(2),
            "stroke-linecap": "round",
            "stroke-opacity": Math.max(0.16, Math.min(0.92, b.alpha)).toFixed(2),
            "data-trail-seg": segIdx,
          })
        );
      }
    });

    overlay.scrollTrails.forEach((st) => {
      svg.appendChild(
        svgEl("line", {
          x1: st.x1.toFixed(1),
          y1: st.y1.toFixed(1),
          x2: st.x2.toFixed(1),
          y2: st.y2.toFixed(1),
          stroke: "#38bdf8",
          "stroke-width": "3.5",
          "stroke-linecap": "round",
          "stroke-opacity": st.alpha.toFixed(2),
          "data-scroll-trail": st.nodeId,
        })
      );
      const dir = st.y2 < st.y1 ? -1 : 1;
      svg.appendChild(
        svgEl("polyline", {
          points: `${(st.x2 - 6).toFixed(1)},${(st.y2 - dir * 7).toFixed(1)} ${st.x2.toFixed(1)},${st.y2.toFixed(1)} ${(st.x2 + 6).toFixed(1)},${(st.y2 - dir * 7).toFixed(1)}`,
          fill: "none",
          stroke: "#38bdf8",
          "stroke-width": "2.4",
          "stroke-linecap": "round",
          "stroke-linejoin": "round",
        })
      );
      const badge = el(
        "div",
        "scroll-trail-badge",
        `scroll ${st.direction === "down" ? "↓" : "↑"} ${st.fromY}→${st.toY} pt`
      );
      badge.style.left = `${Math.max(76, Math.min(vp.w - 76, st.x2))}px`;
      badge.style.top = `${Math.max(24, Math.min(vp.h - 24, (st.y1 + st.y2) * 0.5))}px`;
      screen.appendChild(badge);
    });

    for (const r of overlay.ripples) {
      const outerR = (r.masked ? 16 : 11) + 20 * r.progress;
      const stroke = r.masked ? "#a78bfa" : "#38bdf8";
      svg.appendChild(
        svgEl("circle", {
          cx: r.x.toFixed(1),
          cy: r.y.toFixed(1),
          r: outerR.toFixed(1),
          fill: r.masked ? "rgba(167, 139, 250, 0.16)" : "rgba(56, 189, 248, 0.18)",
          stroke,
          "stroke-width": "2.2",
          "stroke-dasharray": r.masked ? "4 3" : null,
          "data-tap-ripple": r.seq,
        })
      );
    }

    if (overlay.cursor) {
      const c = overlay.cursor;
      const g = svgEl("g", {
        transform: `translate(${c.x.toFixed(1)}, ${c.y.toFixed(1)})`,
        opacity: c.active ? "0.98" : "0.62",
        filter: "url(#nsh-cursor-shadow)",
        "data-virtual-cursor": "true",
      });
      g.appendChild(
        svgEl("circle", {
          cx: "0",
          cy: "0",
          r: c.masked ? "10" : "6.5",
          fill: c.masked ? "rgba(167, 139, 250, 0.25)" : "rgba(56, 189, 248, 0.28)",
          stroke: c.masked ? "#a78bfa" : "#38bdf8",
          "stroke-width": "1.4",
        })
      );
      g.appendChild(
        svgEl("path", {
          d: "M0,0 L0,16.5 L4.1,12.8 L7.1,19.2 L9.6,18.0 L6.6,11.6 L12.0,11.6 Z",
          fill: "#ffffff",
          stroke: "#0f172a",
          "stroke-width": "1.45",
          "stroke-linejoin": "round",
        })
      );
      svg.appendChild(g);
    }

    screen.appendChild(svg);
  }

  _renderCanvas() {
    clear(this.dom.deviceWrap);
    this.dom.offscreenCallout.style.display = "none";

    if (!this.engine) {
      this.dom.deviceWrap.appendChild(
        el("div", "empty-state", "请选择内置 Demo 或导入本地 .nshrec.zst / .nshrec.json / .trace 文件。")
      );
      this.dom.stageEvidencePill.textContent = "未加载";
      return;
    }

    const snap = this.engine.stateAtIndex(this.currentIdx, this.activeSurfaceId);
    const layout = computeLayout(snap);
    const swallow = diagnoseClickSwallow(snap, layout);
    const vp = layout.viewport;

    if (snap.mirror.corrupted) {
      this.dom.stageEvidencePill.className = "pill pill-red";
      this.dom.stageEvidencePill.textContent = "证据缺失 · 停止推断";
    } else if (swallow) {
      this.dom.stageEvidencePill.className = "pill pill-red";
      this.dom.stageEvidencePill.textContent = `遮罩吞点击 · 命中 #${swallow.hitNodeId} 拦截 #${swallow.blockedNodeId}`;
    } else if (this.engine.trace.legacyV2Converted) {
      this.dom.stageEvidencePill.className = "pill pill-source-legacy";
      this.dom.stageEvidencePill.textContent = "Legacy v2 只读兼容 · 已剥离输入长度";
    } else if (this.engine.sourcesPresent.has("trace_model_l3")) {
      this.dom.stageEvidencePill.className = "pill pill-source-l3";
      this.dom.stageEvidencePill.textContent = "Dev Trace L3 模型帧 · 非真机上屏凭证";
    } else if (snap.mirror.nativeSnapshot) {
      this.dom.stageEvidencePill.className = "pill pill-source-l2";
      this.dom.stageEvidencePill.textContent = `TSX L1 + Native Probe L2 (${snap.mirror.nativeSnapshot.nodes.length} 视图) · 零补丁`;
    } else {
      this.dom.stageEvidencePill.className = "pill pill-source-l1";
      this.dom.stageEvidencePill.textContent = `TSX L1 · Surface #${snap.surfaceId} · 零补丁`;
    }

    this.dom.btnZoomReset.textContent = `${Math.round(this.zoom * 100)}%`;

    const isDesktop = vp.w >= 460 || vp.h <= 340;
    const screen = el("div", `device-screen${isDesktop ? " is-desktop" : ""}`);
    screen.style.width = `${vp.w}px`;
    screen.style.height = `${vp.h}px`;

    const orderIndex = new Map();
    (snap.mirror.treeOrder || []).forEach((id, i) => orderIndex.set(id, i));
    const dfsIndex = new Map();
    layout.items.forEach((it, i) => dfsIndex.set(it.id, i));

    const sortedItems = [...layout.items].sort((a, b) => {
      const oa = orderIndex.has(a.id) ? orderIndex.get(a.id) : null;
      const ob = orderIndex.has(b.id) ? orderIndex.get(b.id) : null;
      if (oa != null && ob != null && oa !== ob) return oa - ob;
      return (dfsIndex.get(a.id) ?? 0) - (dfsIndex.get(b.id) ?? 0);
    });

    const offscreenNodes = [];

    for (const item of sortedItems) {
      const n = item.node;
      if (n.kind === "root") continue;

      const isOffscreen =
        item.visibility === "clipped_by_ancestor" ||
        item.visibility === "occluded_by_keyboard" ||
        item.visibility === "outside_viewport" ||
        item.isKeyboardOccluded;
      if (isOffscreen && n.roleCode !== "surface_root" && n.kind !== "scroll") {
        offscreenNodes.push(item);
      }

      if (!item.clippedRect) continue;

      const box = el("div", "node-box");
      box.dataset.nodeId = String(n.id);
      box.style.left = `${item.rect[0]}px`;
      box.style.top = `${item.rect[1]}px`;
      box.style.width = `${item.rect[2]}px`;
      box.style.height = `${item.rect[3]}px`;

      if (item.parentClip) {
        const cTop = Math.max(0, item.parentClip[1] - item.rect[1]);
        const cLeft = Math.max(0, item.parentClip[0] - item.rect[0]);
        const cBottom = Math.max(0, item.rect[1] + item.rect[3] - (item.parentClip[1] + item.parentClip[3]));
        const cRight = Math.max(0, item.rect[0] + item.rect[2] - (item.parentClip[0] + item.parentClip[2]));
        if (cTop > 0 || cRight > 0 || cBottom > 0 || cLeft > 0) {
          box.style.clipPath = `inset(${cTop}px ${cRight}px ${cBottom}px ${cLeft}px)`;
        }
      }

      box.style.background = cssColorFromHex8(n.style.bg);
      box.style.borderRadius = `${n.style.radius}px`;
      box.style.opacity = String(n.style.opacity);
      if (n.style.borderWidth > 0 && n.style.borderColor) {
        box.style.border = `${n.style.borderWidth}px solid ${cssColorFromHex8(n.style.borderColor)}`;
      } else if (this.engine.sourcesPresent.has("trace_model_l3") && !n.style.bg && n.kind !== "view") {
        box.style.border = n.kind === "overlay" ? "1.5px dashed rgba(244, 63, 94, 0.85)" : "1px solid rgba(96, 165, 250, 0.65)";
        box.style.background = n.kind === "overlay" ? "rgba(244, 63, 94, 0.14)" : "rgba(59, 130, 246, 0.14)";
        box.style.borderRadius = "8px";
        if (n.text == null && n.kind !== "input") {
          if (n.kind === "overlay") {
            box.appendChild(el("span", "overlay-callout-tag", `overlay #${n.id}`));
          } else {
            box.appendChild(el("div", "node-text-inner", `${n.kind} #${n.id}`));
          }
        }
      }
      if (this.showWireframe) box.classList.add("show-wireframe");
      if (this.selectedNodeId === n.id) box.classList.add("is-selected");
      if (swallow && swallow.hitNodeId === n.id) {
        box.classList.add("is-swallow-overlay");
        box.appendChild(el("span", "overlay-callout-tag", `INTERCEPTOR #${n.id}`));
      }
      if (swallow && swallow.blockedNodeId === n.id) {
        box.classList.add("is-swallow-blocked");
      }

      if (n.privacy === "mask_subtree" && n.kind !== "input") {
        const ph = el("div", "node-placeholder-badge");
        ph.appendChild(el("strong", "", n.text || "[MaskSubtree]"));
        ph.appendChild(el("span", "", "MaskSubtree · 内部节点与精细轨迹已剥离"));
        box.appendChild(ph);
      } else if (n.kind === "input") {
        const st = n.inputState;
        const isSensitive =
          !st || st.redacted || st.secure || st.imeComposing || n.roleCode === "password_input" || n.testIdCode?.includes("password");
        const inp = el("div", isSensitive ? "node-input-redacted" : "node-input-pill");
        if (isSensitive) {
          inp.appendChild(
            el(
              "span",
              "",
              st?.secure || n.roleCode === "password_input"
                ? "🔒 REDACTED (no length)"
                : "INPUT · REDACTED (no length)"
            )
          );
          if (st?.imeComposing) inp.appendChild(el("span", "pill pill-amber", "IME"));
        } else {
          inp.appendChild(
            el("span", "", st.charLen != null ? `[INPUT · ${st.charLen} chars]` : "REDACTED (no length)")
          );
        }
        box.appendChild(inp);
      } else if (n.text != null) {
        const txt = el("div", `node-text-inner${n.textMasked ? " is-masked" : ""}`, n.text);
        if (n.textStyle) {
          if (n.textStyle.fontSize) txt.style.fontSize = `${n.textStyle.fontSize}px`;
          if (n.textStyle.fontWeight && !n.textMasked) txt.style.fontWeight = String(n.textStyle.fontWeight);
          if (n.textStyle.color && !n.textMasked) txt.style.color = cssColorFromHex8(n.textStyle.color);
        }
        box.appendChild(txt);
      }

      box.addEventListener("click", (e) => {
        e.stopPropagation();
        this.selectNode(n.id);
      });
      screen.appendChild(box);
    }

    if (this.selectedNodeId != null) {
      const selectedItem = layout.byId.get(this.selectedNodeId);
      if (selectedItem && selectedItem.node.kind !== "root") {
        const sel = el("div", "selection-overlay-box");
        sel.style.left = `${selectedItem.rect[0]}px`;
        sel.style.top = `${selectedItem.rect[1]}px`;
        sel.style.width = `${selectedItem.rect[2]}px`;
        sel.style.height = `${selectedItem.rect[3]}px`;
        screen.appendChild(sel);
      }
    }

    // Optional clip boxes overlay
    if (this.showClipBoxes) {
      for (const item of sortedItems) {
        if (item.node.kind === "scroll" || item.node.style.overflowHidden) {
          const cb = el("div", "clip-overlay-box");
          cb.style.left = `${item.rect[0]}px`;
          cb.style.top = `${item.rect[1]}px`;
          cb.style.width = `${item.rect[2]}px`;
          cb.style.height = `${item.rect[3]}px`;
          screen.appendChild(cb);
        }
      }
    }

    // Offscreen / keyboard-occluded ghost outlines
    if (this.showOffscreenGhosts) {
      for (const item of offscreenNodes) {
        const g = el("div", "ghost-offscreen-box");
        g.dataset.nodeId = String(item.id);
        g.style.left = `${item.rect[0]}px`;
        g.style.top = `${item.rect[1]}px`;
        g.style.width = `${item.rect[2]}px`;
        g.style.height = `${item.rect[3]}px`;
        g.appendChild(el("span", "ghost-label", `视口/键盘外 #${item.id}`));
        g.addEventListener("click", (e) => {
          e.stopPropagation();
          this.selectNode(item.id);
        });
        screen.appendChild(g);
      }
    }

    // Explicit Safe-Area / Keyboard Occlusion Band (zero hardcoded `bottom > 120`!)
    if (layout.keyboardInsetBottom > 0) {
      const kbH = layout.effectiveBottomInset;
      const band = el("div", "keyboard-inset-band");
      band.style.height = `${kbH}px`;
      band.appendChild(
        el(
          "div",
          "keyboard-inset-label",
          `Keyboard ${Math.round(layout.keyboardInsetBottom)}pt · SafeArea ${Math.round(layout.safeAreaBottom)}pt → Effective = ${Math.round(kbH)}pt`
        )
      );
      screen.appendChild(band);
    } else if (layout.safeAreaBottom > 0) {
      const line = el("div", "safe-area-line");
      line.style.bottom = `${layout.safeAreaBottom}px`;
      line.appendChild(el("span", "safe-area-label", `safeArea.bottom ${Math.round(layout.safeAreaBottom)}pt`));
      screen.appendChild(line);
    }

    if (this.showTrails && !snap.mirror.corrupted) {
      this._renderInteractionOverlay(screen, vp, layout);
    }

    if (snap.mirror.corrupted) {
      const gap = el("div", "gap-canvas-overlay");
      gap.appendChild(el("strong", "", `证据缺口 (${snap.mirror.activeGap?.reason || "gap"})`));
      gap.appendChild(el("span", "", "缺口后停止增量状态推断，等待新 Epoch / Keyframe"));
      screen.appendChild(gap);
    }

    screen.appendChild(el("div", `device-clip-mask${isDesktop ? " is-desktop" : ""}`));

    const wrap = this.dom.deviceWrap;
    wrap.style.width = `${vp.w * this.zoom}px`;
    wrap.style.height = `${vp.h * this.zoom}px`;
    screen.style.transform = `scale(${this.zoom})`;
    screen.style.transformOrigin = "top left";
    wrap.appendChild(screen);

    if (offscreenNodes.length > 0 && !snap.mirror.corrupted) {
      this.dom.offscreenCallout.style.display = "flex";
      clear(this.dom.offscreenCallout);
      const firstOff = offscreenNodes[0];
      this.dom.offscreenCallout.appendChild(
        el(
          "span",
          "",
          `发现 ${offscreenNodes.length} 个被键盘/视口遮挡节点（如 #${firstOff.id}${firstOff.node.testIdCode ? ` · ${firstOff.node.testIdCode}` : ""}）`
        )
      );
      const jumpBtn = el("button", "btn btn-ghost", "查看节点");
      jumpBtn.type = "button";
      jumpBtn.addEventListener("click", () => {
        this.showOffscreenGhosts = true;
        this.dom.btnOffscreenGhosts.classList.add("btn-active");
        this.selectNode(firstOff.id);
      });
      this.dom.offscreenCallout.appendChild(jumpBtn);
    }
  }

  _renderInspector() {
    const isTreeMode = this.activeInspectorTab === "tree";
    this.dom.inspectorScroll.classList.toggle("is-tree-mode", isTreeMode);
    if (!this.engine) {
      this.treeDom = null;
      clear(this.dom.inspectorScroll);
      this.dom.treeCountBadge.textContent = "0";
      this._updateEventsCountBadge();
      return;
    }

    const snap = this.engine.stateAtIndex(this.currentIdx, this.activeSurfaceId);
    const layout = computeLayout(snap);
    this.dom.treeCountBadge.textContent = String(layout.items.length);
    this._updateEventsCountBadge();

    if (this.activeInspectorTab === "events") {
      this._syncEventsActiveRow(this.eventsAutoFollow);
      return;
    }

    if (isTreeMode) {
      this._renderTreeTab(snap, layout);
      return;
    }

    this.treeDom = null;
    clear(this.dom.inspectorScroll);

    const swallow = diagnoseClickSwallow(snap, layout);
    if (swallow) {
      const card = el("div", "swallow-card");
      card.id = "click-swallow-card";
      const title = el("div", "swallow-card-title");
      title.appendChild(el("span", "", "⚠ 透明遮罩吞点击诊断"));
      title.appendChild(
        el("span", "pill pill-red", swallow.l2Corroborated ? "L1 + L2 双证" : "TSX L1 命中")
      );
      card.appendChild(title);
      const body = el("div", "swallow-card-body");
      body.appendChild(
        el(
          "div",
          "",
          `触摸 (${Math.round(swallow.x)}, ${Math.round(swallow.y)}) pt 命中 #${swallow.hitNodeId} (${swallow.hitTestId || swallow.hitKind})，下方控件 #${swallow.blockedNodeId} (${swallow.blockedTestId || swallow.blockedLabel}) 未收到 onPress 激活。`
        )
      );
      const r1 = el("div", "swallow-card-row");
      r1.appendChild(el("span", "", "命中解析"));
      r1.appendChild(el("span", "", `${swallow.targetResolution}`));
      body.appendChild(r1);
      if (swallow.l2Corroborated) {
        const r2 = el("div", "swallow-card-row");
        r2.appendChild(el("span", "", "Native Probe L2 层序"));
        r2.appendChild(el("span", "", `overlay z=${swallow.l2HitZ} > button z=${swallow.l2BlockedZ}`));
        body.appendChild(r2);
      }
      card.appendChild(body);
      this.dom.inspectorScroll.appendChild(card);
    }

    // Surface & Insets Card
    const surfCard = el("div", "inspector-card");
    surfCard.appendChild(el("div", "card-title", `Surface #${snap.surfaceId} · 视口与安全区 Insets`));
    const kv = (label, val) => {
      const row = el("div", "kv-row");
      row.appendChild(el("span", "kv-label", label));
      row.appendChild(el("span", "kv-val", val));
      return row;
    };
    surfCard.appendChild(kv("尺寸 / 缩放", `${Math.round(layout.viewport.w)}×${Math.round(layout.viewport.h)} pt · @${layout.viewport.scaleFactor || 1}x`));
    surfCard.appendChild(kv("SafeArea Bottom", `${Math.round(layout.safeAreaBottom)} pt`));
    surfCard.appendChild(kv("Keyboard Overlap", `${Math.round(layout.keyboardInsetBottom)} pt`));
    surfCard.appendChild(kv("Effective Bottom", `max(${Math.round(layout.safeAreaBottom)}, ${Math.round(layout.keyboardInsetBottom)}) = ${Math.round(layout.effectiveBottomInset)} pt`));
    surfCard.appendChild(kv("Epoch / Window", `epoch #${snap.epoch} · win #${snap.mirror.windowInstance}`));
    this.dom.inspectorScroll.appendChild(surfCard);

    // Selected Node Card
    const selId = this.selectedNodeId ?? (swallow ? swallow.hitNodeId : null);
    if (selId != null && layout.byId.has(selId)) {
      const entry = layout.byId.get(selId);
      const n = entry.node;
      const nodeCard = el("div", "inspector-card");
      nodeCard.appendChild(el("div", "card-title", `节点 #${n.id} (${n.kind})`));
      nodeCard.appendChild(kv("Generation", `gen=${n.gen} · surface=#${snap.surfaceId}`));
      if (n.testIdCode) nodeCard.appendChild(kv("Allowlist testID", n.testIdCode));
      if (n.roleCode) nodeCard.appendChild(kv("Role Code", n.roleCode));
      nodeCard.appendChild(kv("Privacy Level", n.privacy));
      nodeCard.appendChild(kv("Screen Bounds", `${Math.round(entry.rect[0])}, ${Math.round(entry.rect[1])}, ${Math.round(entry.rect[2])}×${Math.round(entry.rect[3])} pt`));
      nodeCard.appendChild(kv("Visibility", entry.visibility));
      if (n.inputState) {
        const isSec = n.inputState.redacted || n.inputState.secure || n.inputState.imeComposing;
        nodeCard.appendChild(
          kv(
            "Input State",
            isSec
              ? "REDACTED (no length)"
              : n.inputState.charLen != null
                ? `${n.inputState.charLen} chars`
                : "REDACTED (no length)"
          )
        );
      }
      if (n.scrollContent) {
        nodeCard.appendChild(
          kv(
            "Scroll Offset / Content",
            `y=${Math.round(n.scrollOffset[1])} / ${Math.round(n.scrollContent[1])} pt`
          )
        );
      }
      this.dom.inspectorScroll.appendChild(nodeCard);
    }

    // L2 Native Probe Snapshot Card
    if (snap.mirror.nativeSnapshot) {
      const ns = snap.mirror.nativeSnapshot;
      const pCard = el("div", "inspector-card");
      pCard.appendChild(el("div", "card-title", `Native Probe L2 快照 #${ns.snapshotId}`));
      pCard.appendChild(kv("采集节点数", `${ns.nodes.length} (${ns.partial ? "partial" : "complete"})`));
      for (const pn of ns.nodes) {
        const r = el("div", "kv-row");
        r.appendChild(
          el("span", "probe-node-pill", `z=${pn.zOrder} · ${pn.kind}${pn.testIdCode ? ` · ${pn.testIdCode}` : ""}`)
        );
        r.appendChild(
          el("span", "kv-val", pn.linkedNodeId != null ? `→ #${pn.linkedNodeId}` : `native #${pn.nativeLocalId}`)
        );
        pCard.appendChild(r);
      }
      this.dom.inspectorScroll.appendChild(pCard);
    }

    // Concurrent Request Marks Card (clickable mark jump buttons)
    if (this.engine.requestThreads.size > 0) {
      const reqCard = el("div", "inspector-card");
      reqCard.id = "request-threads-card";
      reqCard.appendChild(el("div", "card-title", "并发业务请求轨 (Marks)"));
      for (const [reqId, marks] of this.engine.requestThreads.entries()) {
        const row = el("div", "kv-row request-marks-row");
        row.appendChild(el("span", "kv-label", `Request #${reqId}`));
        const flow = el("div", "request-marks-flow");
        marks.forEach((m, i) => {
          if (i > 0) {
            flow.appendChild(el("span", "mark-arrow", "→"));
          }
          const btn = el("button", `mark-jump-btn${m.idx === this.currentIdx ? " is-active" : ""}`, m.code);
          btn.type = "button";
          btn.dataset.markIdx = String(m.idx);
          btn.dataset.requestId = String(reqId);
          btn.dataset.markCode = String(m.code);
          btn.dataset.surfaceId = String(m.surfaceId);
          const timeLabel = this.engine.isOrdinalOnly
            ? `step ${m.idx + 1}`
            : formatSec(m.tUs, this.engine.startUs);
          btn.title = `跳转至 #${m.seq} (${timeLabel}) · s${m.surfaceId} · ${m.namespace}.${m.code}`;
          btn.addEventListener("click", () => {
            this.stopPlayback();
            if (
              m.surfaceId != null &&
              m.surfaceId !== this.activeSurfaceId &&
              this.engine.surfaceDescriptors.has(m.surfaceId)
            ) {
              this.selectSurface(m.surfaceId);
            }
            this.seekToIndex(m.idx);
          });
          flow.appendChild(btn);
        });
        row.appendChild(flow);
        reqCard.appendChild(row);
      }
      this.dom.inspectorScroll.appendChild(reqCard);
    }
  }

  _initEventsPane() {
    const pane = this.dom.eventsPane;
    if (!pane) return;
    clear(pane);

    const controls = el("div", "events-controls");

    const searchRow = el("div", "events-search-row");
    const searchInput = el("input", "events-search-input");
    searchInput.id = "events-search-input";
    searchInput.type = "search";
    searchInput.placeholder = "搜索 seq / kind / source / code / nodeId / testID / reason...";
    searchInput.setAttribute("aria-label", "搜索事件");
    searchInput.addEventListener("input", () => {
      this.eventsQuery = searchInput.value;
      if (this.eventsDom?.viewport) this.eventsDom.viewport.scrollTop = 0;
      this._recomputeFilteredEvents();
    });
    searchRow.appendChild(searchInput);
    controls.appendChild(searchRow);

    const catGroup = el("div", "events-filter-group");
    catGroup.id = "events-category-filters";
    controls.appendChild(catGroup);

    const sourceGroup = el("div", "events-filter-group");
    sourceGroup.id = "events-source-filters";
    controls.appendChild(sourceGroup);

    const surfaceGroup = el("div", "events-filter-group");
    surfaceGroup.id = "events-surface-filters";
    controls.appendChild(surfaceGroup);

    const metaBar = el("div", "events-meta-bar");
    const matchCountEl = el("span", "", "0 条事件");
    matchCountEl.id = "events-match-count";
    metaBar.appendChild(matchCountEl);

    const metaActions = el("div", "events-meta-actions");
    const btnReset = el("button", "events-mini-btn", "重置");
    btnReset.id = "btn-events-reset";
    btnReset.type = "button";
    btnReset.hidden = true;
    btnReset.addEventListener("click", () => {
      this.eventsQuery = "";
      this.eventsFilterCategories.clear();
      this.eventsFilterSources.clear();
      this.eventsFilterSurfaces.clear();
      searchInput.value = "";
      if (this.eventsDom?.viewport) this.eventsDom.viewport.scrollTop = 0;
      this._syncEventsFilterPillStates();
      this._recomputeFilteredEvents();
    });
    metaActions.appendChild(btnReset);

    const btnAutoFollow = el("button", `events-mini-btn${this.eventsAutoFollow ? " is-active" : ""}`, "自动跟随");
    btnAutoFollow.id = "btn-events-autofollow";
    btnAutoFollow.type = "button";
    btnAutoFollow.setAttribute("aria-pressed", String(this.eventsAutoFollow));
    btnAutoFollow.addEventListener("click", () => {
      this.eventsAutoFollow = !this.eventsAutoFollow;
      btnAutoFollow.classList.toggle("is-active", this.eventsAutoFollow);
      btnAutoFollow.setAttribute("aria-pressed", String(this.eventsAutoFollow));
      if (this.eventsAutoFollow) {
        this._scrollActiveEventIntoView();
      }
    });
    metaActions.appendChild(btnAutoFollow);
    metaBar.appendChild(metaActions);
    controls.appendChild(metaBar);

    const viewport = el("div", "events-list-viewport");
    viewport.id = "events-list-viewport";
    const spacer = el("div", "events-list-spacer");
    spacer.id = "events-list-spacer";
    const items = el("div", "events-list-items");
    items.id = "events-list-items";
    spacer.appendChild(items);
    viewport.appendChild(spacer);

    viewport.addEventListener("scroll", () => {
      if (this._eventsScrollRaf != null) return;
      this._eventsScrollRaf = requestAnimationFrame(() => {
        this._eventsScrollRaf = null;
        this._renderEventsVirtualSlice(false);
      });
    });

    items.addEventListener("click", (e) => {
      const row = e.target.closest(".event-row");
      if (!row || !this.engine) return;
      const idx = Number(row.dataset.eventIdx);
      if (!Number.isFinite(idx) || idx < 0 || idx >= this.engine.events.length) return;
      const entry = this.engine.eventIndex[idx];
      this.stopPlayback();
      if (
        entry &&
        entry.surfaceId != null &&
        entry.surfaceId !== this.activeSurfaceId &&
        this.engine.surfaceDescriptors.has(entry.surfaceId)
      ) {
        this.selectSurface(entry.surfaceId);
      }
      this.seekToIndex(idx);
    });

    pane.appendChild(controls);
    pane.appendChild(viewport);

    this.eventsDom = {
      searchInput,
      catGroup,
      sourceGroup,
      surfaceGroup,
      matchCountEl,
      btnReset,
      btnAutoFollow,
      viewport,
      spacer,
      items,
    };
  }

  _rebuildEventsFilterControls() {
    if (!this.eventsDom) return;
    const { catGroup, sourceGroup, surfaceGroup } = this.eventsDom;
    clear(catGroup);
    clear(sourceGroup);
    clear(surfaceGroup);

    if (!this.engine) return;

    // Category multi-select pills
    catGroup.appendChild(el("span", "events-filter-label", "类型"));
    for (const cat of EVENT_CATEGORIES) {
      const count = this.engine.eventCategoryCounts?.[cat] ?? 0;
      const meta = EVENT_CATEGORY_META[cat] || { label: cat, short: cat };
      const btn = el("button", `events-filter-pill${this.eventsFilterCategories.has(cat) ? " is-active" : ""}`);
      btn.type = "button";
      btn.dataset.eventCategory = cat;
      btn.setAttribute("aria-pressed", String(this.eventsFilterCategories.has(cat)));
      btn.appendChild(el("span", "", meta.label));
      btn.appendChild(el("span", "filter-pill-count", String(count)));
      btn.addEventListener("click", () => {
        if (this.eventsFilterCategories.has(cat)) this.eventsFilterCategories.delete(cat);
        else this.eventsFilterCategories.add(cat);
        if (this.eventsDom?.viewport) this.eventsDom.viewport.scrollTop = 0;
        this._syncEventsFilterPillStates();
        this._recomputeFilteredEvents();
      });
      catGroup.appendChild(btn);
    }

    // Source multi-select pills
    const sources = [...this.engine.eventSourceCounts.keys()];
    if (sources.length > 0) {
      sourceGroup.style.display = "flex";
      sourceGroup.appendChild(el("span", "events-filter-label", "来源"));
      for (const src of sources) {
        const count = this.engine.eventSourceCounts.get(src) ?? 0;
        const info = sourceBadgeInfo(src);
        const btn = el("button", `events-filter-pill${this.eventsFilterSources.has(src) ? " is-active" : ""}`);
        btn.type = "button";
        btn.dataset.eventSource = src;
        btn.setAttribute("aria-pressed", String(this.eventsFilterSources.has(src)));
        btn.appendChild(el("span", "", info.label));
        btn.appendChild(el("span", "filter-pill-count", String(count)));
        btn.addEventListener("click", () => {
          if (this.eventsFilterSources.has(src)) this.eventsFilterSources.delete(src);
          else this.eventsFilterSources.add(src);
          if (this.eventsDom?.viewport) this.eventsDom.viewport.scrollTop = 0;
          this._syncEventsFilterPillStates();
          this._recomputeFilteredEvents();
        });
        sourceGroup.appendChild(btn);
      }
    } else {
      sourceGroup.style.display = "none";
    }

    // Surface multi-select pills
    const surfaceIds = [...new Set([...this.engine.surfaceIds, ...this.engine.eventSurfaceCounts.keys()])].sort(
      (a, b) => a - b
    );
    if (surfaceIds.length > 0) {
      surfaceGroup.style.display = "flex";
      surfaceGroup.appendChild(el("span", "events-filter-label", "界面"));
      for (const sid of surfaceIds) {
        const count = this.engine.eventSurfaceCounts.get(sid) ?? 0;
        const btn = el("button", `events-filter-pill${this.eventsFilterSurfaces.has(sid) ? " is-active" : ""}`);
        btn.type = "button";
        btn.dataset.eventSurface = String(sid);
        btn.setAttribute("aria-pressed", String(this.eventsFilterSurfaces.has(sid)));
        btn.appendChild(el("span", "", `s${sid}`));
        btn.appendChild(el("span", "filter-pill-count", String(count)));
        btn.addEventListener("click", () => {
          if (this.eventsFilterSurfaces.has(sid)) this.eventsFilterSurfaces.delete(sid);
          else this.eventsFilterSurfaces.add(sid);
          if (this.eventsDom?.viewport) this.eventsDom.viewport.scrollTop = 0;
          this._syncEventsFilterPillStates();
          this._recomputeFilteredEvents();
        });
        surfaceGroup.appendChild(btn);
      }
    } else {
      surfaceGroup.style.display = "none";
    }
  }

  _syncEventsFilterPillStates() {
    if (!this.eventsDom) return;
    for (const btn of this.eventsDom.catGroup.querySelectorAll(".events-filter-pill")) {
      const active = this.eventsFilterCategories.has(btn.dataset.eventCategory);
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-pressed", String(active));
    }
    for (const btn of this.eventsDom.sourceGroup.querySelectorAll(".events-filter-pill")) {
      const active = this.eventsFilterSources.has(btn.dataset.eventSource);
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-pressed", String(active));
    }
    for (const btn of this.eventsDom.surfaceGroup.querySelectorAll(".events-filter-pill")) {
      const active = this.eventsFilterSurfaces.has(Number(btn.dataset.eventSurface));
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-pressed", String(active));
    }
  }

  _hasActiveEventFilters() {
    return (
      this.eventsQuery.trim().length > 0 ||
      this.eventsFilterCategories.size > 0 ||
      this.eventsFilterSources.size > 0 ||
      this.eventsFilterSurfaces.size > 0
    );
  }

  _updateEventsCountBadge() {
    if (!this.dom.eventsCountBadge) return;
    const total = this.engine ? this.engine.eventIndex.length : 0;
    const matched = this.filteredEvents.length;
    if (this.engine && this._hasActiveEventFilters()) {
      this.dom.eventsCountBadge.textContent = `${matched}/${total}`;
    } else {
      this.dom.eventsCountBadge.textContent = String(total);
    }
  }

  _recomputeFilteredEvents() {
    if (!this.engine) {
      this.filteredEvents = [];
    } else {
      this.filteredEvents = filterEventIndex(this.engine.eventIndex, {
        query: this.eventsQuery,
        categories: this.eventsFilterCategories,
        sources: this.eventsFilterSources,
        surfaces: this.eventsFilterSurfaces,
      });
    }
    this._eventsRenderVersion += 1;
    this._eventsRenderedState = null;

    if (this.eventsDom) {
      const total = this.engine ? this.engine.eventIndex.length : 0;
      const matched = this.filteredEvents.length;
      this.eventsDom.matchCountEl.textContent = this._hasActiveEventFilters()
        ? `匹配 ${matched} / ${total} 条事件`
        : `共 ${total} 条事件`;
      this.eventsDom.btnReset.hidden = !this._hasActiveEventFilters();
      this.eventsDom.spacer.style.height = `${matched * EVENT_ROW_HEIGHT}px`;
    }
    this._updateEventsCountBadge();
    if (this.activeInspectorTab === "events") {
      this._renderEventsVirtualSlice(true);
    }
  }

  _findFilteredEventPos(eventIdx) {
    const list = this.filteredEvents;
    let lo = 0;
    let hi = list.length - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const cur = list[mid].idx;
      if (cur === eventIdx) return mid;
      if (cur < eventIdx) lo = mid + 1;
      else hi = mid - 1;
    }
    return -1;
  }

  _scrollActiveEventIntoView() {
    if (!this.eventsDom || !this.engine || this.activeInspectorTab !== "events") return;
    const pos = this._findFilteredEventPos(this.currentIdx);
    if (pos < 0) return;
    const vp = this.eventsDom.viewport;
    const vpH = vp.clientHeight || 360;
    const rowTop = pos * EVENT_ROW_HEIGHT;
    const rowBottom = rowTop + EVENT_ROW_HEIGHT;
    if (rowTop < vp.scrollTop || rowBottom > vp.scrollTop + vpH) {
      vp.scrollTop = Math.max(0, rowTop - Math.floor((vpH - EVENT_ROW_HEIGHT) / 2));
      this._renderEventsVirtualSlice(true);
    }
  }

  _syncEventsActiveRow(shouldAutoFollow) {
    if (!this.eventsDom || this.activeInspectorTab !== "events") return;
    if (shouldAutoFollow) {
      this._scrollActiveEventIntoView();
    }
    const rows = this.eventsDom.items.querySelectorAll(".event-row");
    for (const row of rows) {
      row.classList.toggle("is-active", Number(row.dataset.eventIdx) === this.currentIdx);
    }
  }

  _renderEventsVirtualSlice(force = false) {
    if (!this.eventsDom) return;
    const { viewport, spacer, items } = this.eventsDom;
    const list = this.filteredEvents;
    spacer.style.height = `${list.length * EVENT_ROW_HEIGHT}px`;

    if (list.length === 0) {
      if (force || this._eventsRenderedState?.empty !== true) {
        clear(items);
        items.style.transform = "translateY(0px)";
        items.appendChild(
          el("div", "events-empty-state", this.engine ? "无匹配事件，请调整搜索关键词或筛选条件。" : "未加载会话")
        );
        this._eventsRenderedState = { empty: true, version: this._eventsRenderVersion };
      }
      return;
    }

    const vpH = viewport.clientHeight || 400;
    const scrollTop = viewport.scrollTop;
    const start = Math.max(0, Math.floor(scrollTop / EVENT_ROW_HEIGHT) - EVENT_OVERSCAN);
    const end = Math.min(list.length, Math.ceil((scrollTop + vpH) / EVENT_ROW_HEIGHT) + EVENT_OVERSCAN);

    if (
      !force &&
      this._eventsRenderedState &&
      !this._eventsRenderedState.empty &&
      this._eventsRenderedState.version === this._eventsRenderVersion &&
      this._eventsRenderedState.start === start &&
      this._eventsRenderedState.end === end
    ) {
      return;
    }

    this._eventsRenderedState = { empty: false, version: this._eventsRenderVersion, start, end };
    items.style.transform = `translateY(${start * EVENT_ROW_HEIGHT}px)`;

    const frag = document.createDocumentFragment();
    const isOrdinal = this.engine?.isOrdinalOnly;
    const startUs = this.engine?.startUs ?? 0;

    for (let i = start; i < end; i += 1) {
      const entry = list[i];
      const row = el("button", `event-row${entry.idx === this.currentIdx ? " is-active" : ""}`);
      row.type = "button";
      row.dataset.eventIdx = String(entry.idx);
      row.dataset.surfaceId = String(entry.surfaceId);
      row.dataset.category = entry.category;
      const timeText = isOrdinal ? `#${entry.idx + 1}` : formatSec(entry.tUs, startUs);
      row.title = `#${entry.seq} · ${timeText} · s${entry.surfaceId} · ${entry.kind} (${entry.source})\n${entry.summary}`;

      const top = el("div", "event-row-top");
      top.appendChild(el("span", "event-row-time", timeText));
      top.appendChild(
        el("span", `event-surface-badge${entry.surfaceId > 1 ? " is-secondary" : ""}`, `s${entry.surfaceId}`)
      );
      const catMeta = EVENT_CATEGORY_META[entry.category] || { short: entry.category };
      top.appendChild(el("span", `event-cat-badge event-cat-${entry.category}`, catMeta.short));
      top.appendChild(el("span", "event-row-kind", entry.kind));
      top.appendChild(el("span", "event-row-seq", `#${entry.seq}`));
      row.appendChild(top);

      const bottom = el("div", "event-row-bottom");
      bottom.appendChild(el("span", "event-row-summary", entry.summary));
      bottom.appendChild(el("span", "event-row-source", entry.source));
      row.appendChild(bottom);

      frag.appendChild(row);
    }

    clear(items);
    items.appendChild(frag);
  }

  _ensureTreeDom() {
    if (this.treeDom && this.treeDom.controls.parentNode === this.dom.inspectorScroll) {
      return this.treeDom;
    }

    clear(this.dom.inspectorScroll);

    const controls = el("div", "tree-controls");
    const searchWrap = el("div", "tree-search-wrap");
    const searchInput = el("input", "tree-search-input");
    searchInput.type = "search";
    searchInput.placeholder = "搜索 #id / testID / 类型...";
    searchInput.value = this.treeQuery;
    searchInput.addEventListener("input", () => {
      this.treeQuery = searchInput.value;
      this._renderInspector();
    });
    searchWrap.appendChild(searchInput);
    controls.appendChild(searchWrap);

    const filterDefs = [
      ["all", "全部"],
      ["offscreen", "视口外"],
      ["masked", "已遮罩"],
      ["modal_scroll", "遮罩/滚动"],
    ];
    const filterBar = el("div", "tree-filter-bar");
    const filterButtons = new Map();
    for (const [key, label] of filterDefs) {
      const btn = el("button", "filter-pill");
      btn.type = "button";
      btn.dataset.treeFilter = key;
      const labelSpan = el("span", "", label);
      const countSpan = el("span", "filter-pill-count", "0");
      btn.appendChild(labelSpan);
      btn.appendChild(countSpan);
      btn.addEventListener("click", () => {
        this.treeFilter = key;
        this._renderInspector();
      });
      filterBar.appendChild(btn);
      filterButtons.set(key, { btn, countSpan });
    }
    controls.appendChild(filterBar);

    const list = el("div", "tree-list");
    list.id = "tree-outline-list";

    const selectedBar = el("div", "tree-selected-bar");
    selectedBar.id = "tree-selected-bar";
    selectedBar.hidden = true;
    selectedBar.style.display = "none";

    this.dom.inspectorScroll.appendChild(controls);
    this.dom.inspectorScroll.appendChild(list);
    this.dom.inspectorScroll.appendChild(selectedBar);

    this.treeDom = {
      controls,
      searchInput,
      filterBar,
      filterButtons,
      list,
      selectedBar,
    };
    return this.treeDom;
  }

  _renderTreeTab(snap, layout) {
    const treeDom = this._ensureTreeDom();

    if (document.activeElement !== treeDom.searchInput && treeDom.searchInput.value !== this.treeQuery) {
      treeDom.searchInput.value = this.treeQuery;
    }

    const outline = buildTreeOutline(snap, layout, {
      filter: this.treeFilter,
      query: this.treeQuery,
    });

    for (const [key, { btn, countSpan }] of treeDom.filterButtons.entries()) {
      btn.classList.toggle("is-active", this.treeFilter === key);
      countSpan.textContent = `(${outline.counts[key] ?? 0})`;
    }

    const list = treeDom.list;
    clear(list);

    const isFiltering = this.treeFilter !== "all" || this.treeQuery.trim().length > 0;

    if (outline.rows.length === 0) {
      const empty = el("div", "tree-empty");
      empty.appendChild(el("div", "tree-empty-title", "未找到匹配的节点"));
      empty.appendChild(
        el(
          "div",
          "tree-empty-desc",
          this.treeQuery.trim()
            ? `当前搜索词 “${this.treeQuery.trim()}” 与筛选条件下没有可显示的节点。`
            : "当前筛选条件下没有匹配的节点。"
        )
      );
      const resetBtn = el("button", "btn btn-ghost tree-empty-reset", "重置搜索与筛选");
      resetBtn.type = "button";
      resetBtn.addEventListener("click", () => {
        this.treeQuery = "";
        this.treeFilter = "all";
        treeDom.searchInput.value = "";
        this._renderInspector();
      });
      empty.appendChild(resetBtn);
      list.appendChild(empty);
    } else {
      const rowById = new Map();
      for (const r of outline.rows) {
        rowById.set(r.id, r);
      }

      const hasCollapsedAncestor = (row) => {
        if (isFiltering || this.collapsedNodes.size === 0) return false;
        let pid = row.parentId;
        let hops = 0;
        while (pid != null && hops < 128) {
          if (this.collapsedNodes.has(pid)) return true;
          pid = rowById.get(pid)?.parentId ?? null;
          hops += 1;
        }
        return false;
      };

      for (const row of outline.rows) {
        if (hasCollapsedAncestor(row)) continue;

        const item = el(
          "div",
          `tree-row${this.selectedNodeId === row.id ? " is-selected" : ""}${row.contextOnly ? " is-context-only" : ""}`
        );
        item.dataset.treeNodeId = String(row.id);
        item.style.paddingLeft = `${4 + row.depth * 14}px`;

        const isCollapsed = !isFiltering && this.collapsedNodes.has(row.id);
        const caret = el("span", `tree-caret${row.hasChildren ? " is-toggle" : ""}`, row.hasChildren ? (isCollapsed ? "▸" : "▾") : "");
        if (row.hasChildren) {
          caret.title = isCollapsed ? "展开子节点" : "折叠子节点";
          caret.setAttribute("aria-label", caret.title);
          caret.addEventListener("click", (e) => {
            e.stopPropagation();
            if (this.collapsedNodes.has(row.id)) {
              this.collapsedNodes.delete(row.id);
            } else {
              this.collapsedNodes.add(row.id);
            }
            this._renderInspector();
          });
        }
        item.appendChild(caret);

        item.appendChild(el("span", "tree-node-id", `#${row.id}`));
        item.appendChild(
          el("span", "tree-node-kind", row.testIdCode ? `${row.kind} · ${row.testIdCode}` : row.kind)
        );
        if (row.badges.length > 0) {
          const badgesWrap = el("span", "tree-badges");
          for (const b of row.badges) {
            badgesWrap.appendChild(el("span", `tree-badge tone-${b.tone}`, b.label));
          }
          item.appendChild(badgesWrap);
        }

        item.addEventListener("click", () => {
          this.selectNode(row.id);
          if (row.isOffscreen) {
            this.showOffscreenGhosts = true;
            this.dom.btnOffscreenGhosts.classList.add("btn-active");
            this._renderCanvas();
          }
        });
        list.appendChild(item);
      }
    }

    const bar = treeDom.selectedBar;
    clear(bar);
    if (this.selectedNodeId != null) {
      bar.hidden = false;
      bar.style.display = "";
      const head = el("div", "tree-selected-head");
      head.appendChild(el("span", "", `已选节点 #${this.selectedNodeId}`));
      const openBtn = el("button", "btn btn-ghost", "查看属性");
      openBtn.id = "btn-tree-open-detail";
      openBtn.type = "button";
      openBtn.addEventListener("click", () => this.setInspectorTab("inspector"));
      head.appendChild(openBtn);
      bar.appendChild(head);

      const selEntry = layout.byId.get(this.selectedNodeId);
      if (selEntry) {
        const n = selEntry.node;
        const metaParts = [n.kind];
        if (n.testIdCode) metaParts.push(n.testIdCode);
        metaParts.push(selEntry.visibility);
        bar.appendChild(el("div", "tree-selected-meta", metaParts.join(" · ")));
      }
    } else {
      bar.hidden = true;
      bar.style.display = "none";
    }
  }

  _renderTracks() {
    clear(this.dom.trackInteraction);
    clear(this.dom.trackCommit);
    clear(this.dom.trackMark);
    if (!this.engine || this.engine.events.length === 0) return;

    const dur = Math.max(1, this.engine.durationUs);
    const start = this.engine.startUs;

    this.engine.events.forEach((ev, idx) => {
      const pct = Math.max(0, Math.min(100, ((this.engine.eventDisplayUs[idx] - start) / dur) * 100));
      let lane = null;
      let cls = "track-tick";
      if (ev.kind === "touch" || ev.kind === "pointer" || ev.kind === "scroll" || ev.kind === "activation" || ev.kind === "input_state") {
        lane = this.dom.trackInteraction;
        cls += ev.masked ? " tick-masked" : " tick-tap";
      } else if (ev.kind === "mark") {
        lane = this.dom.trackMark;
        cls += ev.code === "bookmark" ? " tick-bookmark" : " tick-mark";
      } else if (ev.kind === "gap") {
        lane = this.dom.trackCommit;
        cls += " tick-gap";
      } else {
        lane = this.dom.trackCommit;
        cls += ev.source === "native_probe_l2" ? " tick-applied" : " tick-commit";
      }
      const tick = el("div", cls);
      tick.style.left = `${pct}%`;
      tick.title = `#${ev.seq} s${ev.surfaceId} ${ev.kind} (${ev.source})`;
      tick.addEventListener("click", (e) => {
        e.stopPropagation();
        this.seekToIndex(idx);
      });
      lane.appendChild(tick);
    });
  }

  _updatePlayhead() {
    if (!this.engine || this.engine.events.length === 0) {
      this.dom.timeReadout.textContent = "0.00 s / 0.00 s";
      this.dom.timeSub.textContent = "seq #0";
      return;
    }
    const ev = this.engine.events[this.currentIdx];
    const tUs = this.engine.eventDisplayUs[this.currentIdx] ?? this.engine.startUs;
    const pct = Math.max(0, Math.min(100, ((tUs - this.engine.startUs) / this.engine.durationUs) * 100));
    this.dom.playheadLine.style.left = `calc(96px + (100% - 108px) * ${(pct / 100).toFixed(4)})`;

    if (this.engine.isOrdinalOnly) {
      this.dom.timeReadout.textContent = `step ${this.currentIdx + 1} / ${this.engine.events.length}`;
    } else {
      this.dom.timeReadout.textContent = `${formatSec(tUs, this.engine.startUs)} / ${formatSec(this.engine.endUs, this.engine.startUs)}`;
    }
    this.dom.timeSub.textContent = `seq #${ev?.seq ?? 0} · s${this.activeSurfaceId} · ${ev?.kind || ""}`;
  }
}

window.__nshReplayApp = new ReplayApp();
