import {
  DEFAULT_IMPORT_LIMITS,
  ReplayEngine,
  buildDiagnosticSummary,
  buildStandaloneReplayHtml,
  buildTreeOutline,
  computeInteractionOverlay,
  computeLayout,
  formatSec,
  lifecycleKey,
} from "./engine.mjs";
import { decodeAnyTraceArrayBuffer } from "./zstd.mjs";

const SVG_NS = "http://www.w3.org/2000/svg";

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

class ReplayApp {
  constructor() {
    // Capture clean static app-shell markup BEFORE dynamic state is rendered so
    // standalone .html export can package a pristine zero-network single-file player.
    const shellNode = document.querySelector(".app-shell");
    this.pristineShellHtml = shellNode ? shellNode.outerHTML : "";

    this.sessions = new Map();
    this.activeSessionKey = null;
    this.engine = null;
    this.activeFormatMeta = null;
    this.currentIdx = 0;
    this.selectedNodeId = null;
    this.zoom = 0.72;
    this.showWireframe = false;
    this.showClipBoxes = false;
    this.showOffscreenGhosts = false;
    this.showTrails = true;
    this.activeInspectorTab = "inspector"; // "inspector" | "tree"
    this.treeFilter = "all"; // "all" | "offscreen" | "masked" | "modal_scroll"
    this.treeQuery = "";
    this.collapsedNodes = new Set();
    this.skipInactive = true;
    this.speed = 1;
    this.playing = false;
    this.rafId = null;
    this.lastFrameTs = 0;
    this.playClockUs = 0;
    this.lastExportedHtml = null;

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
      treeCountBadge: document.getElementById("tree-count-badge"),
      inspectorScroll: document.getElementById("inspector-scroll"),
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
        const decoded = decodeAnyTraceArrayBuffer(buf, DEFAULT_IMPORT_LIMITS.maxFileBytes);
        const key = `local:${file.name}`;
        this.loadTraceObject(
          key,
          file.name,
          decoded.trace,
          decoded.formatMeta.uncompressedBytes,
          decoded.formatMeta
        );
        if (decoded.formatMeta.format === "nshrec.zst") {
          this._showToast(
            `已离线解压 ${file.name} (${formatBytes(decoded.formatMeta.compressedBytes)} → ${formatBytes(decoded.formatMeta.uncompressedBytes)}, ${decoded.formatMeta.ratio.toFixed(1)}×, ${decoded.formatMeta.decodeMs.toFixed(1)}ms)`
          );
        } else {
          this._showToast(`已导入 ${file.name}`);
        }
      } catch (err) {
        this._showError(`导入被拒绝：${err?.message || String(err)}`);
      } finally {
        this.dom.fileInput.value = "";
      }
    });

    this.dom.sessionSelect.addEventListener("change", () => {
      const key = this.dom.sessionSelect.value;
      if (this.sessions.has(key)) {
        this._activateSession(key);
      }
    });

    this.dom.btnClear.addEventListener("click", () => {
      this.stopPlayback();
      this.engine = null;
      this.activeSessionKey = null;
      this.activeFormatMeta = null;
      this.selectedNodeId = null;
      this._showError("");
      this._renderAll();
      this._showToast("已清空当前会话视图");
    });

    this.dom.btnExportHtml.addEventListener("click", () => {
      this.exportStandaloneHtml();
    });

    this.dom.btnCopySummary.addEventListener("click", async () => {
      if (!this.engine) return;
      const snap = this.engine.stateAtIndex(this.currentIdx);
      const summary = buildDiagnosticSummary(this.engine, snap, this.selectedNodeId);
      try {
        if (navigator.clipboard?.writeText) {
          await navigator.clipboard.writeText(summary);
        }
      } catch {
        // Fallback when clipboard permissions are unavailable in headless browsers
      }
      this.dom.btnCopySummary.dataset.lastSummary = summary;
      this._showToast("已复制脱敏排查摘要");
    });

    this.dom.btnZoomOut.addEventListener("click", () => {
      this.zoom = Math.max(0.4, Number((this.zoom - 0.1).toFixed(2)));
      this._renderCanvas();
    });
    this.dom.btnZoomIn.addEventListener("click", () => {
      this.zoom = Math.min(1.4, Number((this.zoom + 0.1).toFixed(2)));
      this._renderCanvas();
    });
    this.dom.btnZoomReset.addEventListener("click", () => {
      this.zoom = 0.72;
      this._renderCanvas();
    });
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

    this.dom.btnPlay.addEventListener("click", () => {
      if (!this.engine) return;
      if (this.playing) this.stopPlayback();
      else this.startPlayback();
    });

    const speedButtons = [
      [this.dom.btnSpeed05, 0.5],
      [this.dom.btnSpeed1, 1],
      [this.dom.btnSpeed2, 2],
    ];
    for (const [btn, spd] of speedButtons) {
      btn.addEventListener("click", () => {
        this.speed = spd;
        for (const [b, s] of speedButtons) b.classList.toggle("btn-active", s === spd);
      });
    }

    this.dom.btnSkipInactive.addEventListener("click", () => {
      this.skipInactive = !this.skipInactive;
      this.dom.btnSkipInactive.classList.toggle("btn-active", this.skipInactive);
    });

    this.dom.btnPrevBatch.addEventListener("click", () => this.stepBatch(-1));
    this.dom.btnNextBatch.addEventListener("click", () => this.stepBatch(1));
    this.dom.btnBookmarkJump.addEventListener("click", () => this.jumpNextBookmark());

    // Drag / click scrubbing on any of the three timeline tracks
    const lanes = [
      this.dom.trackInteraction,
      this.dom.trackCommit,
      this.dom.trackMark,
    ];
    let scrubbing = false;
    const scrubFromClientX = (lane, clientX) => {
      if (!this.engine) return;
      const rect = lane.getBoundingClientRect();
      const ratio = Math.max(0, Math.min(1, (clientX - rect.left) / Math.max(1, rect.width)));
      const targetUs = this.engine.startUs + ratio * this.engine.durationUs;
      const idx = this.engine.indexAtTime(targetUs);
      this.seekToIndex(idx);
    };
    for (const lane of lanes) {
      lane.addEventListener("pointerdown", (e) => {
        if (e.target.classList.contains("track-dot")) return;
        this.stopPlayback();
        scrubbing = true;
        scrubFromClientX(lane, e.clientX);
      });
    }
    window.addEventListener("pointermove", (e) => {
      if (!scrubbing) return;
      scrubFromClientX(this.dom.trackCommit, e.clientX);
    });
    window.addEventListener("pointerup", () => {
      scrubbing = false;
    });
  }

  setInspectorTab(tab) {
    this.activeInspectorTab = tab === "tree" ? "tree" : "inspector";
    const isTree = this.activeInspectorTab === "tree";
    this.dom.tabInspector.classList.toggle("is-active", !isTree);
    this.dom.tabInspector.setAttribute("aria-selected", String(!isTree));
    this.dom.tabTree.classList.toggle("is-active", isTree);
    this.dom.tabTree.setAttribute("aria-selected", String(isTree));
    this.dom.inspectorScroll.classList.toggle("is-tree-mode", isTree);
    this._renderInspector();
    if (isTree && this.selectedNodeId != null) {
      this._scrollTreeRowIntoView(this.selectedNodeId);
    }
  }

  selectNode(nodeId, { fromCanvas = false, switchToInspector = false } = {}) {
    this.selectedNodeId = nodeId;
    if (this.engine && nodeId != null) {
      // Auto-expand all ancestors in tree so the selected row is always reachable
      const snap = this.engine.stateAtIndex(this.currentIdx);
      let cur = snap.mirror.nodes.get(nodeId);
      let hops = 0;
      while (cur && cur.parent != null && hops < 128) {
        this.collapsedNodes.delete(cur.parent);
        cur = snap.mirror.nodes.get(cur.parent);
        hops += 1;
      }
    }
    if (switchToInspector && this.activeInspectorTab !== "inspector") {
      this.setInspectorTab("inspector");
      this._renderCanvas();
      return;
    }
    this._renderCanvas();
    this._renderInspector();
    if (fromCanvas && this.activeInspectorTab === "tree" && nodeId != null) {
      this._scrollTreeRowIntoView(nodeId);
    }
  }

  _scrollTreeRowIntoView(nodeId) {
    const row = this.dom.inspectorScroll.querySelector(`.tree-row[data-tree-node-id="${nodeId}"]`);
    if (row && typeof row.scrollIntoView === "function") {
      row.scrollIntoView({ block: "nearest" });
    }
  }

  exportStandaloneHtml() {
    if (!this.engine) {
      this._showToast("请先加载会话后再导出");
      return null;
    }
    const entry = this.sessions.get(this.activeSessionKey);
    const styleEl = document.getElementById("nsh-replay-style") || document.querySelector("style");
    const runtimeEl = document.getElementById("nsh-replay-runtime");
    if (!styleEl || !runtimeEl || !this.pristineShellHtml) {
      this._showError("无法导出独立回放包：缺少内联模板资源");
      return null;
    }
    try {
      const html = buildStandaloneReplayHtml({
        sessionLabel: entry?.label || this.engine.trace.title,
        trace: this.engine.trace,
        formatMeta: this.activeFormatMeta,
        cssText: styleEl.textContent,
        shellHtml: this.pristineShellHtml,
        runtimeJs: runtimeEl.textContent,
        theme: this.dom.root.getAttribute("data-theme") || "light",
      });
      this.lastExportedHtml = html;
      const base = sanitizeFilename(this.engine.trace.sessionId || "nsh-replay");
      const filename = `${base}.replay.html`;
      const blob = new Blob([html], { type: "text/html;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = filename;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      setTimeout(() => URL.revokeObjectURL(url), 1000);
      this._showToast(`已导出独立离线回放包 ${filename} (${formatBytes(blob.size)})`);
      return { filename, size: blob.size, html };
    } catch (err) {
      this._showError(`导出独立回放包失败：${err?.message || String(err)}`);
      return null;
    }
  }

  _loadEmbeddedDemos() {
    const embedded = window.__NSH_REPLAY_DEMOS__ || [];
    for (const item of embedded) {
      try {
        const engine = new ReplayEngine(item.trace);
        this.sessions.set(item.key, {
          label: item.label,
          engine,
          formatMeta: item.formatMeta || null,
        });
      } catch (err) {
        this._showError(`内置样例解析失败: ${err?.message || String(err)}`);
      }
    }
    this._refreshSessionSelect();
    if (embedded.length > 0 && this.sessions.has(embedded[0].key)) {
      this._activateSession(embedded[0].key);
    } else {
      this._renderAll();
    }
  }

  loadTraceObject(key, label, trace, byteLength = null, formatMeta = null) {
    this._showError("");
    const engine = new ReplayEngine(trace, byteLength);
    this.sessions.set(key, { label, engine, formatMeta });
    this._refreshSessionSelect();
    this._activateSession(key);
  }

  _refreshSessionSelect() {
    clear(this.dom.sessionSelect);
    for (const [key, entry] of this.sessions.entries()) {
      const opt = el("option", "", entry.label);
      opt.value = key;
      if (key === this.activeSessionKey) opt.selected = true;
      this.dom.sessionSelect.appendChild(opt);
    }
  }

  _activateSession(key) {
    this.stopPlayback();
    this._showError("");
    const entry = this.sessions.get(key);
    if (!entry) return;
    this.activeSessionKey = key;
    this.engine = entry.engine;
    this.activeFormatMeta = entry.formatMeta || null;
    this.collapsedNodes.clear();
    this.dom.sessionSelect.value = key;
    this.currentIdx = Math.max(0, this.engine.defaultStartIndex());
    this.playClockUs = this.engine.events[this.currentIdx]?.tUs ?? this.engine.startUs;

    // Pre-select the most diagnostically relevant node at the initial bookmark (e.g. offscreen card)
    const snap = this.engine.stateAtIndex(this.currentIdx);
    const layout = computeLayout(snap);
    const offscreen = layout.items.find(
      (it) =>
        it.id !== 1 &&
        (it.visibility === "clipped_by_ancestor" || it.visibility === "occluded_by_keyboard")
    );
    this.selectedNodeId = offscreen ? offscreen.id : (layout.items[1]?.id ?? null);

    this._renderTimelineTracks();
    this._renderAll();
  }

  seekToIndex(idx) {
    if (!this.engine || this.engine.events.length === 0) return;
    this.currentIdx = Math.max(0, Math.min(idx, this.engine.events.length - 1));
    this.playClockUs = this.engine.events[this.currentIdx].tUs;
    this._renderAll();
  }

  stepBatch(delta) {
    if (!this.engine) return;
    this.stopPlayback();
    const commits = this.engine.commitIndices;
    if (commits.length === 0) {
      this.seekToIndex(this.currentIdx + delta);
      return;
    }
    if (delta > 0) {
      const next = commits.find((i) => i > this.currentIdx);
      this.seekToIndex(next != null ? next : this.engine.events.length - 1);
    } else {
      let prev = 0;
      for (const i of commits) {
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
    const next =
      this.engine.bookmarks.find((b) => b.idx > this.currentIdx) || this.engine.bookmarks[0];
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

      // Skip long inactive pauses (> 650 ms between adjacent events) when Skip Inactive is enabled
      if (this.skipInactive) {
        const nextEv = this.engine.events[this.currentIdx + 1];
        if (nextEv && nextEv.tUs - this.playClockUs > 650_000) {
          this.playClockUs = nextEv.tUs - 120_000;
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

  _renderAll() {
    this._renderMetaStrip();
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
    const platShort = t.platform.split("(")[0].trim() || t.platform;
    const platPill = el("span", "pill pill-truncate", platShort);
    platPill.title = t.platform;
    this.dom.metaStrip.appendChild(platPill);
    this.dom.metaStrip.appendChild(
      el("span", "pill pill-mono", formatSec(this.engine.endUs, this.engine.startUs))
    );

    const fm = this.activeFormatMeta;
    if (fm && fm.format === "nshrec.zst") {
      const zstPill = el(
        "span",
        "pill pill-mono pill-purple",
        `.nshrec.zst · ${formatBytes(fm.compressedBytes)} (${fm.ratio.toFixed(1)}× / -${fm.savingsPct.toFixed(0)}%)`
      );
      zstPill.id = "meta-format-pill";
      zstPill.title = `NSHR Zstd 容器 · 原始 ${formatBytes(fm.uncompressedBytes)} · CRC32 ${fm.crc32Hex || "-"} · 解压 ${(fm.decodeMs ?? 0).toFixed(2)} ms`;
      this.dom.metaStrip.appendChild(zstPill);
    } else if (fm && fm.compressedBytes != null && fm.ratio > 1.05) {
      const zstPill = el(
        "span",
        "pill pill-mono",
        `Zstd ${formatBytes(fm.compressedBytes)} (${fm.ratio.toFixed(1)}×)`
      );
      zstPill.id = "meta-format-pill";
      zstPill.title = `对应 .nshrec.zst 压缩体积 ${formatBytes(fm.compressedBytes)}（相对 Pretty JSON ${formatBytes(fm.uncompressedBytes)} 压缩 ${fm.ratio.toFixed(1)}×）`;
      this.dom.metaStrip.appendChild(zstPill);
    } else {
      const verPill = el(
        "span",
        "pill pill-mono",
        fm?.uncompressedBytes ? `.nshrec.json · ${formatBytes(fm.uncompressedBytes)}` : `v${t.version}`
      );
      verPill.id = "meta-format-pill";
      this.dom.metaStrip.appendChild(verPill);
    }

    const status = t.integrity.status;
    const integrityPill = el(
      "span",
      `pill ${status === "complete" ? "pill-green" : "pill-amber"}`,
      status === "complete" ? "完整会话" : `含证据缺口 (${t.integrity.gapCount})`
    );
    this.dom.metaStrip.appendChild(integrityPill);
  }

  _renderInteractionOverlay(screen, vp, layout) {
    const overlay = computeInteractionOverlay(
      this.engine,
      this.currentIdx,
      this.playClockUs,
      layout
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
    // Drop shadow filter for crisp virtual cursor in both light & dark canvas modes
    const filter = svgEl("filter", { id: "nsh-cursor-shadow", x: "-40%", y: "-40%", width: "180%", height: "180%" });
    filter.appendChild(
      svgEl("feDropShadow", { dx: "0", dy: "1.5", stdDeviation: "2", "flood-color": "#020617", "flood-opacity": "0.45" })
    );
    defs.appendChild(filter);
    svg.appendChild(defs);

    // 1. Pointer fading trail segments
    overlay.trailSegments.forEach((seg, segIdx) => {
      for (let i = 1; i < seg.length; i += 1) {
        const a = seg[i - 1];
        const b = seg[i];
        const progress = i / (seg.length - 1);
        const opacity = Math.max(0.14, Math.min(0.92, b.alpha * (0.28 + 0.72 * progress)));
        const width = 1.6 + 2.8 * progress;
        const isScroll = b.phase === "scroll";
        svg.appendChild(
          svgEl("line", {
            x1: a.x.toFixed(1),
            y1: a.y.toFixed(1),
            x2: b.x.toFixed(1),
            y2: b.y.toFixed(1),
            stroke: isScroll ? "#818cf8" : "#38bdf8",
            "stroke-width": width.toFixed(2),
            "stroke-linecap": "round",
            "stroke-opacity": opacity.toFixed(2),
            "data-trail-seg": segIdx,
          })
        );
      }
      // Subtle sample beads along the trail
      for (let i = 0; i < seg.length; i += 1) {
        const pt = seg[i];
        const progress = seg.length > 1 ? i / (seg.length - 1) : 1;
        svg.appendChild(
          svgEl("circle", {
            cx: pt.x.toFixed(1),
            cy: pt.y.toFixed(1),
            r: (1.5 + 1.5 * progress).toFixed(1),
            fill: pt.phase === "scroll" ? "#a5b4fc" : "#7dd3fc",
            "fill-opacity": Math.max(0.15, pt.alpha * 0.65).toFixed(2),
          })
        );
      }
    });

    // 2. Scroll direction fading swipe trail + directional chevron + badge
    overlay.scrollTrails.forEach((st, idx) => {
      const gradId = `nsh-scroll-grad-${idx}`;
      const grad = svgEl("linearGradient", {
        id: gradId,
        gradientUnits: "userSpaceOnUse",
        x1: st.x1.toFixed(1),
        y1: st.y1.toFixed(1),
        x2: st.x2.toFixed(1),
        y2: st.y2.toFixed(1),
      });
      grad.appendChild(svgEl("stop", { offset: "0%", "stop-color": "#6366f1", "stop-opacity": "0.06" }));
      grad.appendChild(svgEl("stop", { offset: "65%", "stop-color": "#818cf8", "stop-opacity": (0.72 * st.alpha).toFixed(2) }));
      grad.appendChild(svgEl("stop", { offset: "100%", "stop-color": "#38bdf8", "stop-opacity": (0.95 * st.alpha).toFixed(2) }));
      defs.appendChild(grad);

      // Soft outer glow stroke
      svg.appendChild(
        svgEl("line", {
          x1: st.x1.toFixed(1),
          y1: st.y1.toFixed(1),
          x2: st.x2.toFixed(1),
          y2: st.y2.toFixed(1),
          stroke: `url(#${gradId})`,
          "stroke-width": "10",
          "stroke-linecap": "round",
          "stroke-opacity": (0.28 * st.alpha).toFixed(2),
        })
      );
      // Core crisp swipe line
      svg.appendChild(
        svgEl("line", {
          x1: st.x1.toFixed(1),
          y1: st.y1.toFixed(1),
          x2: st.x2.toFixed(1),
          y2: st.y2.toFixed(1),
          stroke: `url(#${gradId})`,
          "stroke-width": "3.5",
          "stroke-linecap": "round",
          "data-scroll-trail": st.nodeId,
        })
      );
      // Arrowhead chevron at gesture head
      const dir = st.y2 < st.y1 ? -1 : 1;
      const tipX = st.x2;
      const tipY = st.y2;
      svg.appendChild(
        svgEl("polyline", {
          points: `${(tipX - 6).toFixed(1)},${(tipY - dir * 7).toFixed(1)} ${tipX.toFixed(1)},${tipY.toFixed(1)} ${(tipX + 6).toFixed(1)},${(tipY - dir * 7).toFixed(1)}`,
          fill: "none",
          stroke: "#38bdf8",
          "stroke-width": "2.4",
          "stroke-linecap": "round",
          "stroke-linejoin": "round",
          "stroke-opacity": (0.95 * st.alpha).toFixed(2),
        })
      );

      const badge = el(
        "div",
        "scroll-trail-badge",
        `scroll ${st.direction === "down" ? "↓" : "↑"} ${st.fromY}→${st.toY} pt`
      );
      badge.style.left = `${Math.max(76, Math.min(vp.w - 76, st.x2))}px`;
      badge.style.top = `${Math.max(24, Math.min(vp.h - 24, (st.y1 + st.y2) * 0.5))}px`;
      badge.style.opacity = String(Math.max(0.45, st.alpha).toFixed(2));
      screen.appendChild(badge);
    });

    // 3. Expanding concentric tap ripples
    for (const r of overlay.ripples) {
      const baseR = r.masked ? 16 : 11;
      const outerR = baseR + 20 * r.progress;
      const innerR = Math.max(4, baseR * 0.45 + 9 * r.progress);
      const alpha = Math.max(0.18, 1 - r.progress * 0.78);
      const stroke = r.masked ? "#a78bfa" : "#38bdf8";
      svg.appendChild(
        svgEl("circle", {
          cx: r.x.toFixed(1),
          cy: r.y.toFixed(1),
          r: outerR.toFixed(1),
          fill: r.masked ? "rgba(167, 139, 250, 0.14)" : "rgba(56, 189, 248, 0.16)",
          stroke,
          "stroke-width": r.masked ? "2" : "2.2",
          "stroke-dasharray": r.masked ? "4 3" : null,
          "stroke-opacity": alpha.toFixed(2),
          "data-tap-ripple": r.seq,
        })
      );
      svg.appendChild(
        svgEl("circle", {
          cx: r.x.toFixed(1),
          cy: r.y.toFixed(1),
          r: innerR.toFixed(1),
          fill: "none",
          stroke,
          "stroke-width": "1.6",
          "stroke-opacity": Math.min(1, alpha + 0.15).toFixed(2),
        })
      );
    }

    // 4. Smooth virtual cursor pointer
    if (overlay.cursor) {
      const c = overlay.cursor;
      const g = svgEl("g", {
        transform: `translate(${c.x.toFixed(1)}, ${c.y.toFixed(1)})`,
        opacity: c.active ? "0.98" : "0.62",
        filter: "url(#nsh-cursor-shadow)",
        "data-virtual-cursor": "true",
      });
      // Subtle focus ring under pointer tip
      g.appendChild(
        svgEl("circle", {
          cx: "0",
          cy: "0",
          r: c.masked ? "10" : "6.5",
          fill: c.masked ? "rgba(167, 139, 250, 0.25)" : "rgba(56, 189, 248, 0.28)",
          stroke: c.masked ? "#a78bfa" : "#38bdf8",
          "stroke-width": "1.4",
          "stroke-dasharray": c.masked ? "3 2" : null,
        })
      );
      // Classic crisp macOS/rrweb vector pointer arrow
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
      const empty = el(
        "div",
        "empty-state",
        "请选择内置 Demo 或导入本地脱敏 .nshrec.json / .nshrec.zst 文件。"
      );
      this.dom.deviceWrap.appendChild(empty);
      this.dom.stageEvidencePill.textContent = "未加载";
      return;
    }

    const snap = this.engine.stateAtIndex(this.currentIdx);
    const layout = computeLayout(snap);
    const vp = layout.viewport;

    // Update top-right evidence summary pill on stage toolbar
    if (snap.mirror.corrupted) {
      this.dom.stageEvidencePill.className = "pill pill-red";
      this.dom.stageEvidencePill.textContent = "证据缺失 · 停止推断";
    } else if (snap.evidence.unappliedCount > 0) {
      this.dom.stageEvidencePill.className = "pill pill-amber";
      this.dom.stageEvidencePill.textContent = `引擎已提交 · ${snap.evidence.unappliedCount} 批未确认应用 · 显示未知`;
    } else {
      this.dom.stageEvidencePill.className = "pill pill-green";
      this.dom.stageEvidencePill.textContent = "引擎已提交 · 平台已应用 · 显示未知";
    }

    this.dom.btnZoomReset.textContent = `${Math.round(this.zoom * 100)}%`;

    const screen = el("div", `device-screen${vp.w >= 460 ? " is-desktop" : ""}`);
    screen.style.width = `${vp.w}px`;
    screen.style.height = `${vp.h}px`;

    // Respect real NSH front-to-back paint order: strictly follow treeOrder (pre-order DFS),
    // never breadth-first depth sort (otherwise deep scroll children paint over shallower Modals!).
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

    let offscreenNodes = [];

    for (const item of sortedItems) {
      const n = item.node;
      if (n.kind === "root") continue;

      const isBelowClip =
        item.parentClip != null &&
        item.rect[1] + item.rect[3] > item.parentClip[1] + item.parentClip[3] + 1;
      const isOffscreen =
        item.visibility === "clipped_by_ancestor" ||
        item.visibility === "occluded_by_keyboard" ||
        item.visibility === "outside_viewport";
      if (isOffscreen && n.kind === "view" && isBelowClip) {
        offscreenNodes.push(item);
      }

      // Strictly respect ancestor clipping for real rendered views (1:1 overflow: hidden fidelity)
      if (!item.clippedRect) {
        continue;
      }

      const box = el("div", "node-box");
      box.dataset.nodeId = String(n.id);
      box.style.left = `${item.rect[0]}px`;
      box.style.top = `${item.rect[1]}px`;
      box.style.width = `${item.rect[2]}px`;
      box.style.height = `${item.rect[3]}px`;

      // Compute exact clip-path inset against parentClip so partially scrolled children never bleed
      // over top headers or bottom input bars.
      if (item.parentClip) {
        const cTop = Math.max(0, item.parentClip[1] - item.rect[1]);
        const cLeft = Math.max(0, item.parentClip[0] - item.rect[0]);
        const cBottom = Math.max(
          0,
          item.rect[1] + item.rect[3] - (item.parentClip[1] + item.parentClip[3])
        );
        const cRight = Math.max(
          0,
          item.rect[0] + item.rect[2] - (item.parentClip[0] + item.parentClip[2])
        );
        if (cTop > 0 || cRight > 0 || cBottom > 0 || cLeft > 0) {
          box.style.clipPath = `inset(${cTop}px ${cRight}px ${cBottom}px ${cLeft}px)`;
        }
      }

      box.style.background = cssColorFromHex8(n.style.bg);
      box.style.borderRadius = `${n.style.radius}px`;
      box.style.opacity = String(n.style.opacity);
      if (n.style.borderWidth > 0 && n.style.borderColor) {
        box.style.border = `${n.style.borderWidth}px solid ${cssColorFromHex8(n.style.borderColor)}`;
      }
      if (this.showWireframe) box.classList.add("show-wireframe");
      if (this.selectedNodeId === n.id) box.classList.add("is-selected");

      if (n.placeholder) {
        const ph = el("div", "node-placeholder-badge");
        ph.appendChild(el("strong", "", `[${n.placeholder.control}]`));
        ph.appendChild(
          el("span", "", n.privacy === "mask_subtree" ? "MaskSubtree · 内部已剥离" : "已脱敏占位")
        );
        box.appendChild(ph);
      } else if (n.kind === "input") {
        const inp = el("div", "node-input-pill");
        const st = n.inputState || { len: 0, composing: false, secure: false };
        inp.appendChild(
          el("span", "", st.len > 0 ? `[INPUT · ${st.len} chars]` : "[INPUT · empty]")
        );
        if (st.composing) {
          inp.appendChild(el("span", "pill pill-amber", "IME"));
        }
        box.appendChild(inp);
      } else if (n.text != null) {
        const txt = el("div", `node-text-inner${n.textMasked ? " is-masked" : ""}`, n.text);
        const ts = n.textStyle;
        if (ts) {
          const fs = ts.fontSize || 12;
          const lh = ts.lineHeight || fs * 1.35;
          if (ts.fontSize) {
            txt.style.fontSize = `${n.textMasked ? Math.min(12, Math.max(10, fs - 1)) : fs}px`;
          }
          if (ts.lineHeight && !n.textMasked) {
            txt.style.lineHeight = `${ts.lineHeight}px`;
          }
          if (ts.fontWeight && !n.textMasked) {
            txt.style.fontWeight = String(ts.fontWeight);
          }
          if (ts.color && !n.textMasked) {
            txt.style.color = cssColorFromHex8(ts.color);
          }
          if (ts.textAlign) {
            txt.style.textAlign = ts.textAlign;
            if (ts.textAlign === "center") txt.style.justifyContent = "center";
            else if (ts.textAlign === "right") txt.style.justifyContent = "flex-end";
          }
          const isTightSingleLine =
            !n.textMasked && item.rect[3] <= lh * 1.65 && !n.text.includes("\n");
          if (ts.noWrap || isTightSingleLine) {
            txt.style.whiteSpace = "nowrap";
            txt.style.overflow = "visible";
          } else {
            txt.style.whiteSpace = "pre-wrap";
          }
        }
        box.appendChild(txt);
      }

      box.addEventListener("click", (e) => {
        e.stopPropagation();
        this.selectNode(n.id, { fromCanvas: true });
      });

      screen.appendChild(box);

      if (this.showClipBoxes && (n.style.overflowHidden || n.kind === "scroll")) {
        const clipBox = el("div", "clip-overlay-box");
        clipBox.style.left = `${item.rect[0]}px`;
        clipBox.style.top = `${item.rect[1]}px`;
        clipBox.style.width = `${item.rect[2]}px`;
        clipBox.style.height = `${item.rect[3]}px`;
        screen.appendChild(clipBox);
      }
    }

    // System Keyboard Inset placeholder band (when bottom inset > 120 pt)
    if (layout.keyboardInsetBottom > 120) {
      const kb = el("div", "keyboard-inset-band");
      kb.style.height = `${layout.keyboardInsetBottom}px`;
      kb.appendChild(el("div", "keyboard-inset-title", "System Keyboard Inset"));
      kb.appendChild(
        el(
          "div",
          "keyboard-inset-sub",
          `inset.bottom = ${Math.round(layout.keyboardInsetBottom)} pt · 系统键盘占位`
        )
      );
      screen.appendChild(kb);
    }

    // Dedicated ghost overlay layer for offscreen/keyboard-occluded containers (only below fold)
    if (this.showOffscreenGhosts && !snap.mirror.corrupted) {
      for (const item of offscreenNodes) {
        const ghost = el("div", "ghost-offscreen-box");
        ghost.dataset.nodeId = String(item.id);
        ghost.style.left = `${item.rect[0]}px`;
        ghost.style.top = `${item.rect[1]}px`;
        ghost.style.width = `${item.rect[2]}px`;
        ghost.style.height = `${item.rect[3]}px`;
        ghost.appendChild(el("span", "", `视口外节点 #${item.id}`));
        ghost.appendChild(el("span", "pill pill-amber", "被裁剪 / 键盘下"));
        ghost.addEventListener("click", (e) => {
          e.stopPropagation();
          this.selectNode(item.id, { fromCanvas: true });
        });
        screen.appendChild(ghost);
      }
    }

    // Dedicated selection outline overlay (never occludes child text!)
    if (this.selectedNodeId != null && !snap.mirror.corrupted) {
      const sel = layout.byId.get(this.selectedNodeId);
      if (sel && sel.id !== snap.mirror.root) {
        const targetRect = sel.clippedRect || (this.showOffscreenGhosts ? sel.rect : null);
        if (targetRect) {
          const outline = el("div", "selection-overlay-box");
          outline.style.left = `${targetRect[0]}px`;
          outline.style.top = `${targetRect[1]}px`;
          outline.style.width = `${targetRect[2]}px`;
          outline.style.height = `${targetRect[3]}px`;
          outline.style.borderRadius = `${Math.max(4, sel.node.style.radius)}px`;
          screen.appendChild(outline);
        }
      }
    }

    // Smooth virtual cursor, click ripples, and swipe/scroll fading trail overlay
    if (this.showTrails && !snap.mirror.corrupted) {
      this._renderInteractionOverlay(screen, vp, layout);
    } else if (snap.activeTap && !snap.mirror.corrupted) {
      // Minimal fallback ripple when trails are toggled off
      const ripple = el("div", `tap-ripple${snap.activeTap.masked ? " is-masked" : ""}`);
      ripple.style.left = `${snap.activeTap.x}px`;
      ripple.style.top = `${snap.activeTap.y}px`;
      screen.appendChild(ripple);
    }

    // Explicit Evidence Gap Overlay (never show stale canvas as static truth!)
    if (snap.mirror.corrupted && snap.mirror.activeGap) {
      const g = snap.mirror.activeGap;
      const overlay = el("div", "gap-canvas-overlay");
      overlay.appendChild(el("span", "pill pill-red", `GAP · ${g.reason.toUpperCase()}`));
      overlay.appendChild(el("div", "gap-canvas-title", "证据缺失区间 · 画面不可推断"));
      overlay.appendChild(
        el(
          "div",
          "gap-canvas-desc",
          `在 ${formatSec(g.tUs, this.engine.startUs)} (seq #${g.seq}) 发生 ${g.reason}，丢失约 ${g.lost} 条操作。为防止误判，回放器已停止应用后续增量。`
        )
      );
      const actions = el("div", "ctrl-group");
      const gapRange = this.engine.gapRanges.find(
        (r) => this.currentIdx >= r.startIdx && this.currentIdx <= r.endIdx
      );
      if (gapRange && gapRange.startIdx > 0) {
        const backBtn = el("button", "btn btn-primary", "回到缺口前一帧");
        backBtn.addEventListener("click", () => this.seekToIndex(gapRange.startIdx - 1));
        actions.appendChild(backBtn);
      }
      if (gapRange && gapRange.nextRecoveryIdx != null) {
        const nextBtn = el("button", "btn", "跳至下一个完整快照");
        nextBtn.addEventListener("click", () => this.seekToIndex(gapRange.nextRecoveryIdx));
        actions.appendChild(nextBtn);
      }
      overlay.appendChild(actions);
      screen.appendChild(overlay);
    }

    const clipMask = el("div", `device-clip-mask${vp.w >= 460 ? " is-desktop" : ""}`);
    screen.appendChild(clipMask);
    this.dom.deviceWrap.style.transform = `scale(${this.zoom})`;
    this.dom.deviceWrap.appendChild(screen);

    // Offscreen / keyboard-occluded callout helper
    if (!snap.mirror.corrupted && offscreenNodes.length > 0) {
      clear(this.dom.offscreenCallout);
      const target = offscreenNodes[0];
      this.dom.offscreenCallout.appendChild(
        el(
          "span",
          "",
          `发现 ${offscreenNodes.length} 个已提交节点位于视口/裁剪区外（如 #${target.id}）`
        )
      );
      const focusBtn = el("button", "btn", `定位 #${target.id}`);
      focusBtn.addEventListener("click", () => {
        this.showOffscreenGhosts = true;
        this.dom.btnOffscreenGhosts.classList.add("btn-active");
        this.selectNode(target.id, { fromCanvas: true });
      });
      this.dom.offscreenCallout.appendChild(focusBtn);
      this.dom.offscreenCallout.style.display = "flex";
    }
  }

  _renderInspector() {
    clear(this.dom.inspectorScroll);
    if (!this.engine) {
      this.dom.treeCountBadge.textContent = "0";
      this.dom.inspectorScroll.appendChild(el("div", "empty-state", "暂无检查数据"));
      return;
    }

    const snap = this.engine.stateAtIndex(this.currentIdx);
    const layout = computeLayout(snap);
    this.dom.treeCountBadge.textContent = String(layout.items.length);

    if (this.activeInspectorTab === "tree") {
      this._renderTreeOutlineTab(snap, layout);
      return;
    }

    this._renderPropertyInspectorTab(snap, layout);
  }

  _renderTreeOutlineTab(snap, layout) {
    const outline = buildTreeOutline(snap, layout, {
      filter: this.treeFilter,
      query: this.treeQuery,
    });

    // 1. Quick filter capsules + search input
    const controls = el("div", "tree-controls");
    const filterBar = el("div", "tree-filter-bar");
    const filters = [
      { key: "all", label: "全部", count: outline.counts.all },
      { key: "offscreen", label: "视口外", count: outline.counts.offscreen },
      { key: "masked", label: "敏感遮罩", count: outline.counts.masked },
      { key: "modal_scroll", label: "模态与滚动", count: outline.counts.modal_scroll },
    ];
    for (const f of filters) {
      const btn = el(
        "button",
        `filter-pill${this.treeFilter === f.key ? " is-active" : ""}`
      );
      btn.type = "button";
      btn.dataset.treeFilter = f.key;
      btn.appendChild(el("span", "", f.label));
      btn.appendChild(el("span", "filter-pill-count", String(f.count)));
      btn.addEventListener("click", () => {
        this.treeFilter = f.key;
        this._renderInspector();
      });
      filterBar.appendChild(btn);
    }
    controls.appendChild(filterBar);

    const searchWrap = el("div", "tree-search-wrap");
    const input = document.createElement("input");
    input.id = "tree-search-input";
    input.type = "search";
    input.className = "tree-search-input";
    input.placeholder = "筛选 #id / 节点类型 / 状态...";
    input.value = this.treeQuery;
    input.addEventListener("input", () => {
      const pos = input.selectionStart;
      this.treeQuery = input.value;
      this._renderInspector();
      const restored = document.getElementById("tree-search-input");
      if (restored) {
        restored.focus();
        if (pos != null) restored.setSelectionRange(pos, pos);
      }
    });
    searchWrap.appendChild(input);
    controls.appendChild(searchWrap);
    this.dom.inspectorScroll.appendChild(controls);

    // 2. Collapsible DFS node list
    const list = el("div", "tree-list");
    list.id = "tree-outline-list";
    const filteringActive = this.treeFilter !== "all" || this.treeQuery.trim().length > 0;

    if (outline.rows.length === 0) {
      list.appendChild(el("div", "empty-state", "当前筛选条件下无匹配节点"));
    } else {
      // Determine visibility under manual collapse state (ignored while searching/filtering)
      const hiddenByCollapse = new Set();
      for (const row of outline.rows) {
        if (!filteringActive && row.parentId != null) {
          if (this.collapsedNodes.has(row.parentId) || hiddenByCollapse.has(row.parentId)) {
            hiddenByCollapse.add(row.id);
            continue;
          }
        }
        const rowEl = el(
          "div",
          `tree-row${this.selectedNodeId === row.id ? " is-selected" : ""}${row.contextOnly ? " is-context-only" : ""}`
        );
        rowEl.dataset.treeNodeId = String(row.id);
        rowEl.style.paddingLeft = `${4 + row.depth * 14}px`;

        const isCollapsed = !filteringActive && this.collapsedNodes.has(row.id);
        const caret = el(
          "span",
          `tree-caret${row.hasChildren ? " is-toggle" : ""}`,
          row.hasChildren ? (isCollapsed ? "▸" : "▾") : "·"
        );
        if (row.hasChildren) {
          caret.title = isCollapsed ? "展开子树" : "折叠子树";
          caret.addEventListener("click", (e) => {
            e.stopPropagation();
            if (this.collapsedNodes.has(row.id)) this.collapsedNodes.delete(row.id);
            else this.collapsedNodes.add(row.id);
            this._renderInspector();
          });
        }
        rowEl.appendChild(caret);
        rowEl.appendChild(el("span", "tree-node-id", `#${row.id}`));
        rowEl.appendChild(el("span", "tree-node-kind", row.kind));

        if (row.badges.length > 0) {
          const bWrap = el("span", "tree-badges");
          for (const b of row.badges.slice(0, 2)) {
            bWrap.appendChild(el("span", `tree-badge tone-${b.tone}`, b.label));
          }
          rowEl.appendChild(bWrap);
        }

        rowEl.appendChild(
          el("span", "tree-node-size", `${Math.round(row.rect[2])}×${Math.round(row.rect[3])}`)
        );

        rowEl.addEventListener("click", () => {
          // If offscreen node clicked in tree, make offscreen ghost outline visible so highlight is seen
          if (row.isOffscreen && !this.showOffscreenGhosts) {
            this.showOffscreenGhosts = true;
            this.dom.btnOffscreenGhosts.classList.add("btn-active");
          }
          this.selectNode(row.id, { fromCanvas: false });
        });
        rowEl.addEventListener("dblclick", () => {
          this.selectNode(row.id, { switchToInspector: true });
        });

        list.appendChild(rowEl);
      }
    }
    this.dom.inspectorScroll.appendChild(list);

    // 3. Pinned compact selected-node summary bar with quick jump to full Property Inspector
    const selectedEntry =
      this.selectedNodeId != null ? layout.byId.get(this.selectedNodeId) : null;
    if (selectedEntry) {
      const n = selectedEntry.node;
      const bar = el("div", "tree-selected-bar");
      bar.id = "tree-selected-bar";
      const head = el("div", "tree-selected-head");
      head.appendChild(el("strong", "", `已选 #${n.id} · ${n.kind} (gen ${n.gen})`));
      const detailBtn = el("button", "btn btn-ghost", "属性详情 →");
      detailBtn.id = "btn-tree-open-detail";
      detailBtn.style.height = "24px";
      detailBtn.style.padding = "0 7px";
      detailBtn.addEventListener("click", () => this.setInspectorTab("inspector"));
      head.appendChild(detailBtn);
      bar.appendChild(head);

      const visMap = {
        visible: "可视",
        clipped_by_ancestor: "父裁剪外",
        occluded_by_keyboard: "键盘遮挡",
        outside_viewport: "视口外",
        hidden: "隐藏",
      };
      bar.appendChild(
        el(
          "div",
          "tree-selected-meta",
          `(${Math.round(selectedEntry.rect[0])}, ${Math.round(selectedEntry.rect[1])}) ${Math.round(selectedEntry.rect[2])}×${Math.round(selectedEntry.rect[3])} pt · ${visMap[selectedEntry.visibility] || selectedEntry.visibility} · ${n.privacy}`
        )
      );
      this.dom.inspectorScroll.appendChild(bar);
    }
  }

  _renderPropertyInspectorTab(snap, layout) {
    // 1. Three-State Evidence Section (always visible!)
    const evSection = el("div");
    evSection.appendChild(el("h3", "section-title", "三态证据状态"));
    const grid = el("div", "evidence-grid");

    const c1 = el("div", `evidence-badge ${snap.evidence.committed ? "is-ok" : "is-unknown"}`);
    c1.appendChild(el("span", "evidence-badge-label", "引擎已提交"));
    c1.appendChild(
      el(
        "span",
        "evidence-badge-sub",
        snap.evidence.committed
          ? `共 ${snap.evidence.appliedCount + snap.evidence.unappliedCount} 批`
          : "尚无提交"
      )
    );

    const c2 = el(
      "div",
      `evidence-badge ${
        snap.evidence.unappliedCount > 0
          ? "is-warn"
          : snap.evidence.applied
            ? "is-ok"
            : "is-unknown"
      }`
    );
    c2.appendChild(el("span", "evidence-badge-label", "平台已应用"));
    c2.appendChild(
      el(
        "span",
        "evidence-badge-sub",
        snap.evidence.unappliedCount > 0
          ? `待确认: ${snap.evidence.unappliedBatches.map((b) => `#${b}`).join(",")}`
          : snap.evidence.applied
            ? `已确认 ${snap.evidence.appliedCount} 批`
            : "未确认"
      )
    );

    const c3 = el("div", "evidence-badge is-unknown");
    c3.appendChild(el("span", "evidence-badge-label", "实际显示未知"));
    c3.appendChild(el("span", "evidence-badge-sub", "不承诺已上屏"));

    grid.append(c1, c2, c3);
    evSection.appendChild(grid);
    this.dom.inspectorScroll.appendChild(evSection);

    // 2. Selected Node Inspector
    const nodeSection = el("div");
    nodeSection.appendChild(el("h3", "section-title", "选中节点检查器"));
    const selectedEntry =
      this.selectedNodeId != null ? layout.byId.get(this.selectedNodeId) : null;

    if (!selectedEntry) {
      nodeSection.appendChild(el("div", "pill", "点击左侧画布或节点树中任意节点查看详情"));
    } else {
      const n = selectedEntry.node;
      const lkey = lifecycleKey(snap.surface, snap.epoch, n.id, n.createdSeq);
      const kv = el("div", "kv-list");
      const addRow = (k, v) => {
        kv.appendChild(el("div", "kv-k", k));
        kv.appendChild(el("div", "kv-v", v));
      };
      addRow("匿名节点", `#${n.id} · ${n.kind} (gen ${n.gen})`);
      addRow("生命周期键", lkey);
      addRow("隐私策略", n.privacy);
      addRow(
        "屏幕坐标",
        `x=${Math.round(selectedEntry.rect[0])}, y=${Math.round(selectedEntry.rect[1])}, ${Math.round(selectedEntry.rect[2])}×${Math.round(selectedEntry.rect[3])} pt`
      );
      addRow(
        "相对坐标",
        `x=${Math.round(n.frame[0])}, y=${Math.round(n.frame[1])}, ${Math.round(n.frame[2])}×${Math.round(n.frame[3])} pt`
      );
      const visText = {
        visible: "可视区域内",
        clipped_by_ancestor: "父裁剪区外（视口外）",
        occluded_by_keyboard: "被底部键盘遮挡",
        outside_viewport: "屏幕视口外",
        hidden: "隐藏 (hidden/opacity=0)",
      }[selectedEntry.visibility];
      addRow("可见性", visText);
      if (n.kind === "scroll") {
        addRow("实际滚动", `x=${Math.round(n.scrollOffset[0])}, y=${Math.round(n.scrollOffset[1])} pt`);
      }
      if (n.inputState) {
        addRow(
          "输入状态",
          `len=${n.inputState.len}, composing=${n.inputState.composing} (零明文)`
        );
      }
      if (n.placeholder) {
        addRow("占位说明", `${n.placeholder.control}: ${n.placeholder.reason}`);
      }
      addRow(
        "上次变更",
        `seq #${n.lastChangeSeq}${n.lastChangeBatch != null ? ` · batch #${n.lastChangeBatch}` : ""}`
      );
      nodeSection.appendChild(kv);

      // Parent chain breadcrumb
      const crumbs = el("div", "breadcrumb");
      const chain = [];
      let cur = n;
      let hops = 0;
      while (cur && hops < 16) {
        chain.unshift(cur);
        cur = cur.parent != null ? snap.mirror.nodes.get(cur.parent) : null;
        hops += 1;
      }
      for (const cn of chain) {
        const b = el("button", "crumb-btn", `#${cn.id} ${cn.kind}`);
        b.addEventListener("click", () => this.selectNode(cn.id));
        crumbs.appendChild(b);
      }
      nodeSection.appendChild(crumbs);

      // Node lifecycle history jump (Create -> Modify -> Remove/Delete)
      const hist = this.engine.getNodeLifecycleHistory(snap.surface, snap.epoch, n);
      if (hist && hist.events.length > 0) {
        const hTitle = el("h3", "section-title", "节点生命周期历史（点击跳转）");
        hTitle.style.marginTop = "12px";
        nodeSection.appendChild(hTitle);
        const hList = el("div", "history-list");
        for (const he of hist.events) {
          const item = el(
            "button",
            `history-item${he.idx === this.currentIdx ? " is-current" : ""}`
          );
          const labelMap = {
            create: "创建 Create",
            modify: `变更 ${he.op || "Update"}`,
            remove: "移除 Remove",
            delete: "销毁 Delete",
          };
          item.appendChild(el("span", "", labelMap[he.type] || he.type));
          item.appendChild(
            el(
              "span",
              "time-sub",
              `${formatSec(he.tUs, this.engine.startUs)} · B#${he.batch}`
            )
          );
          item.addEventListener("click", () => this.seekToIndex(he.idx));
          hList.appendChild(item);
        }
        nodeSection.appendChild(hList);
      }
    }
    this.dom.inspectorScroll.appendChild(nodeSection);

    // 3. Concurrent Request Marks & Bookmarks
    const markSection = el("div");
    markSection.appendChild(el("h3", "section-title", "并发业务标记与问题书签"));
    const mList = el("div", "mark-list");
    const allMarks = [];
    this.engine.events.forEach((e, idx) => {
      if (e.kind === "mark") {
        const dict = this.engine.markDict.get(`${e.namespace}:${e.code}`);
        allMarks.push({
          idx,
          seq: e.seq,
          tUs: e.tUs,
          namespace: e.namespace,
          code: e.code,
          request: e.request ?? null,
          label: dict?.label ?? `${e.namespace}.${e.code}`,
        });
      }
    });
    for (const m of allMarks) {
      const btn = el("button", `mark-item${m.idx === this.currentIdx ? " is-current" : ""}`);
      const left = el("span", "ctrl-group");
      if (m.code === "bookmark") {
        left.appendChild(el("span", "pill pill-red", "问题标记"));
      } else if (m.request != null) {
        left.appendChild(
          el("span", `req-chip ${m.request === 2 ? "req-2" : "req-1"}`, `req #${m.request}`)
        );
      }
      left.appendChild(el("span", "", m.label));
      btn.appendChild(left);
      btn.appendChild(el("span", "time-sub", formatSec(m.tUs, this.engine.startUs)));
      btn.addEventListener("click", () => this.seekToIndex(m.idx));
      mList.appendChild(btn);
    }
    markSection.appendChild(mList);
    this.dom.inspectorScroll.appendChild(markSection);
  }

  _renderTimelineTracks() {
    clear(this.dom.trackInteraction);
    clear(this.dom.trackCommit);
    clear(this.dom.trackMark);
    if (!this.engine) return;

    const pct = (tUs) =>
      `${Math.max(0, Math.min(100, ((tUs - this.engine.startUs) / this.engine.durationUs) * 100))}%`;

    // Render grey evidence gap bands across all three lanes
    for (const gap of this.engine.gapRanges) {
      const leftPct = ((gap.startUs - this.engine.startUs) / this.engine.durationUs) * 100;
      const widthPct = Math.max(
        2,
        ((gap.endUs - gap.startUs) / this.engine.durationUs) * 100
      );
      for (const lane of [
        this.dom.trackInteraction,
        this.dom.trackCommit,
        this.dom.trackMark,
      ]) {
        const band = el("div", "track-gap-band");
        band.style.left = `${leftPct}%`;
        band.style.width = `${widthPct}%`;
        band.title = `证据缺失 (${gap.reason}, lost=${gap.lost})`;
        lane.appendChild(band);
      }
    }

    this.engine.events.forEach((ev, idx) => {
      const left = pct(ev.tUs);
      if (
        ev.kind === "tap" ||
        ev.kind === "pointer" ||
        ev.kind === "scroll" ||
        ev.kind === "viewport"
      ) {
        const dot = el(
          "div",
          `track-dot ${
            ev.kind === "tap"
              ? "is-tap"
              : ev.kind === "pointer"
                ? "is-pointer"
                : ev.kind === "scroll"
                  ? "is-scroll"
                  : "is-viewport"
          }`
        );
        dot.style.left = left;
        dot.title = `${ev.kind}${ev.phase ? `.${ev.phase}` : ""} · ${formatSec(ev.tUs, this.engine.startUs)}`;
        dot.addEventListener("click", () => this.seekToIndex(idx));
        this.dom.trackInteraction.appendChild(dot);
      } else if (ev.kind === "commit" || ev.kind === "checkpoint") {
        let cls = "is-checkpoint";
        if (ev.kind === "commit") {
          const st = this.engine.batchStatus.get(ev.batch);
          cls = st && st.appliedIdx != null ? "is-commit-applied" : "is-commit-unapplied";
        }
        const dot = el("div", `track-dot ${cls}`);
        dot.style.left = left;
        dot.title =
          ev.kind === "commit"
            ? `Commit B#${ev.batch} (${ev.ops.length} ops) · ${formatSec(ev.tUs, this.engine.startUs)}`
            : `Checkpoint · ${formatSec(ev.tUs, this.engine.startUs)}`;
        dot.addEventListener("click", () => this.seekToIndex(idx));
        this.dom.trackCommit.appendChild(dot);
      } else if (ev.kind === "mark") {
        const cls =
          ev.code === "bookmark"
            ? "is-bookmark"
            : ev.request === 2
              ? "is-mark-r2"
              : "is-mark-r1";
        const dot = el("div", `track-dot ${cls}`);
        dot.style.left = left;
        dot.title = `${ev.namespace}.${ev.code}${ev.request ? ` [req #${ev.request}]` : ""} · ${formatSec(ev.tUs, this.engine.startUs)}`;
        dot.addEventListener("click", () => this.seekToIndex(idx));
        this.dom.trackMark.appendChild(dot);
      }
    });
  }

  _updatePlayhead() {
    if (!this.engine || this.engine.events.length === 0) {
      this.dom.timeReadout.textContent = "0.00 s / 0.00 s";
      this.dom.timeSub.textContent = "seq #0";
      this.dom.playheadLine.style.display = "none";
      return;
    }
    const ev = this.engine.events[this.currentIdx];
    this.dom.timeReadout.textContent = `${formatSec(ev.tUs, this.engine.startUs)} / ${formatSec(this.engine.endUs, this.engine.startUs)}`;
    this.dom.timeSub.textContent = `seq #${ev.seq} · ${ev.kind}${ev.batch ? ` · B#${ev.batch}` : ""}`;

    const laneRect = this.dom.trackCommit.getBoundingClientRect();
    const wrapRect = this.dom.tracksWrap.getBoundingClientRect();
    if (laneRect.width > 0) {
      const ratio = Math.max(
        0,
        Math.min(1, (ev.tUs - this.engine.startUs) / this.engine.durationUs)
      );
      const x = laneRect.left - wrapRect.left + ratio * laneRect.width;
      this.dom.playheadLine.style.display = "block";
      this.dom.playheadLine.style.left = `${x}px`;
    }
  }
}

window.__nshReplayApp = new ReplayApp();
