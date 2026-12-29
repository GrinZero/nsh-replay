import {
  ReplayEngine,
  buildDiagnosticSummary,
  computeLayout,
  formatSec,
  lifecycleKey,
} from "./engine.mjs";

function el(tag, className = "", text = null) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = String(text);
  return node;
}

function clear(node) {
  while (node.firstChild) node.removeChild(node.firstChild);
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

class ReplayApp {
  constructor() {
    this.sessions = new Map();
    this.activeSessionKey = null;
    this.engine = null;
    this.currentIdx = 0;
    this.selectedNodeId = null;
    this.zoom = 0.72;
    this.showWireframe = false;
    this.showClipBoxes = false;
    this.showOffscreenGhosts = false;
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

    this._bindEvents();
    this._loadEmbeddedDemos();
  }

  _showToast(message) {
    this.dom.toast.textContent = message;
    this.dom.toast.classList.add("is-visible");
    clearTimeout(this._toastTimer);
    this._toastTimer = setTimeout(() => {
      this.dom.toast.classList.remove("is-visible");
    }, 2200);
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
      this.dom.btnTheme.textContent = next === "dark" ? "浅色模式" : "深色模式";
    });

    this.dom.btnImport.addEventListener("click", () => this.dom.fileInput.click());
    this.dom.fileInput.addEventListener("change", async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      try {
        const text = await file.text();
        const parsed = JSON.parse(text);
        const key = `local:${file.name}`;
        this.loadTraceObject(key, file.name, parsed, file.size);
        this._showToast(`已导入 ${file.name}`);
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
      this.selectedNodeId = null;
      this._showError("");
      this._renderAll();
      this._showToast("已清空当前会话视图");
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

  _loadEmbeddedDemos() {
    const embedded = window.__NSH_REPLAY_DEMOS__ || [];
    for (const item of embedded) {
      try {
        const engine = new ReplayEngine(item.trace);
        this.sessions.set(item.key, { label: item.label, engine });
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

  loadTraceObject(key, label, trace, byteLength = null) {
    this._showError("");
    const engine = new ReplayEngine(trace, byteLength);
    this.sessions.set(key, { label, engine });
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
    this.dom.sessionSelect.value = key;
    this.currentIdx = Math.max(0, this.engine.defaultStartIndex());
    this.playClockUs = this.engine.events[this.currentIdx]?.tUs ?? this.engine.startUs;

    // Pre-select the most diagnostically relevant node at the initial bookmark (e.g. offscreen card)
    const snap = this.engine.stateAtIndex(this.currentIdx);
    const layout = computeLayout(snap);
    const offscreen = layout.items.find(
      (it) => it.id !== 1 && (it.visibility === "clipped_by_ancestor" || it.visibility === "occluded_by_keyboard")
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
    this.dom.metaStrip.appendChild(el("span", "pill", t.appVersion));
    this.dom.metaStrip.appendChild(el("span", "pill", t.platform));
    this.dom.metaStrip.appendChild(
      el("span", "pill pill-mono", formatSec(this.engine.endUs, this.engine.startUs))
    );
    this.dom.metaStrip.appendChild(el("span", "pill pill-mono", `v${t.version}`));

    const status = t.integrity.status;
    const integrityPill = el(
      "span",
      `pill ${status === "complete" ? "pill-green" : "pill-amber"}`,
      status === "complete"
        ? "完整会话"
        : `含证据缺口 (${t.integrity.gapCount})`
    );
    this.dom.metaStrip.appendChild(integrityPill);
  }

  _renderCanvas() {
    clear(this.dom.deviceWrap);
    this.dom.offscreenCallout.style.display = "none";

    if (!this.engine) {
      const empty = el("div", "empty-state", "请选择内置 Demo 或导入本地脱敏 .nshrec.json 文件。");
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
        ph.appendChild(el("span", "", n.privacy === "mask_subtree" ? "MaskSubtree · 内部已剥离" : "已脱敏占位"));
        box.appendChild(ph);
      } else if (n.kind === "input") {
        const inp = el("div", "node-input-pill");
        const st = n.inputState || { len: 0, composing: false, secure: false };
        inp.appendChild(
          el(
            "span",
            "",
            st.len > 0 ? `[INPUT · ${st.len} chars]` : "[INPUT · empty]"
          )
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
          // CoreText single-line tight frames (height <= ~1.65x lineHeight) should never wrap
          // due to sub-pixel font metric differences between CoreText and Chromium.
          const isTightSingleLine = !n.textMasked && item.rect[3] <= lh * 1.65 && !n.text.includes("\n");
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
        this.selectedNodeId = n.id;
        this._renderCanvas();
        this._renderInspector();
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
          this.selectedNodeId = item.id;
          this._renderCanvas();
          this._renderInspector();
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

    // Active Tap Ripple
    if (snap.activeTap && !snap.mirror.corrupted) {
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
        this.selectedNodeId = target.id;
        this._renderCanvas();
        this._renderInspector();
      });
      this.dom.offscreenCallout.appendChild(focusBtn);
      this.dom.offscreenCallout.style.display = "flex";
    }
  }

  _renderInspector() {
    clear(this.dom.inspectorScroll);
    if (!this.engine) {
      this.dom.inspectorScroll.appendChild(el("div", "empty-state", "暂无检查数据"));
      return;
    }

    const snap = this.engine.stateAtIndex(this.currentIdx);
    const layout = computeLayout(snap);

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
      nodeSection.appendChild(el("div", "pill", "点击左侧画布中任意节点查看详情与历史"));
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
        b.addEventListener("click", () => {
          this.selectedNodeId = cn.id;
          this._renderCanvas();
          this._renderInspector();
        });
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
      const btn = el(
        "button",
        `mark-item${m.idx === this.currentIdx ? " is-current" : ""}`
      );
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
      if (ev.kind === "tap" || ev.kind === "scroll" || ev.kind === "viewport") {
        const dot = el(
          "div",
          `track-dot ${
            ev.kind === "tap"
              ? "is-tap"
              : ev.kind === "scroll"
                ? "is-scroll"
                : "is-viewport"
          }`
        );
        dot.style.left = left;
        dot.title = `${ev.kind} · ${formatSec(ev.tUs, this.engine.startUs)}`;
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
