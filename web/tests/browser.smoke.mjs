import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "../..");
const htmlPath = path.join(rootDir, "nsh-replay.html");
const demoZstPath = path.join(rootDir, "demo.nshrec.zst");
const legacyZstPath = path.join(rootDir, "real-macos-demo.nshrec.zst");
const artifactsDir = path.join(rootDir, "artifacts");

function findCachedChromium() {
  const cacheRoots = [
    path.join(os.homedir(), "Library", "Caches", "ms-playwright"),
    path.join(os.homedir(), ".cache", "ms-playwright"),
  ];
  for (const cacheRoot of cacheRoots) {
    if (!fs.existsSync(cacheRoot)) continue;
    const dirs = fs
      .readdirSync(cacheRoot)
      .filter((d) => d.startsWith("chromium-"))
      .sort()
      .reverse();
    for (const dir of dirs) {
      const candidates = [
        path.join(cacheRoot, dir, "chrome-mac-arm64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"),
        path.join(cacheRoot, dir, "chrome-mac", "Chromium.app", "Contents", "MacOS", "Chromium"),
        path.join(cacheRoot, dir, "chrome-mac-arm64", "Chromium.app", "Contents", "MacOS", "Chromium"),
        path.join(cacheRoot, dir, "chrome-linux64", "chrome"),
        path.join(cacheRoot, dir, "chrome-linux", "chrome"),
      ];
      for (const c of candidates) {
        if (fs.existsSync(c)) return c;
      }
    }
  }
  return undefined;
}

async function loadPlaywrightCore() {
  try {
    return await import("playwright-core");
  } catch {
    const npxRoot = path.join(os.homedir(), ".npm", "_npx");
    if (fs.existsSync(npxRoot)) {
      for (const dir of fs.readdirSync(npxRoot)) {
        const candidate = path.join(npxRoot, dir, "node_modules", "playwright-core", "index.mjs");
        if (fs.existsSync(candidate)) {
          return await import(pathToFileURL(candidate).href);
        }
      }
    }
    throw new Error("Could not resolve playwright-core. Install playwright-core or run via npx.");
  }
}

async function run() {
  const { chromium } = await loadPlaywrightCore();
  fs.mkdirSync(artifactsDir, { recursive: true });
  assert.ok(fs.existsSync(htmlPath), `Missing built offline player at ${htmlPath}`);

  const executablePath = findCachedChromium();
  const browser = await chromium.launch({
    headless: true,
    ...(executablePath ? { executablePath } : {}),
  });

  const context = await browser.newContext({
    viewport: { width: 1440, height: 920 },
    deviceScaleFactor: 2,
    acceptDownloads: true,
  });

  const externalRequests = [];
  await context.route("**/*", (route) => {
    const url = route.request().url();
    if (url.startsWith("file://") || url.startsWith("data:") || url.startsWith("blob:")) {
      route.continue();
    } else {
      externalRequests.push(url);
      route.abort("blockedbyclient");
    }
  });

  const page = await context.newPage();
  const consoleErrors = [];
  const pageErrors = [];
  page.on("console", (msg) => {
    if (msg.type() === "error") consoleErrors.push(msg.text());
  });
  page.on("pageerror", (err) => pageErrors.push(String(err)));

  await page.goto(pathToFileURL(htmlPath).href, { waitUntil: "load" });
  await page.waitForSelector(".device-screen");

  // 1. Default view lands at QA bookmark (5.10s) showing Overlay Click-Swallow card + Keyboard Occlusion + Password REDACTED (no length) + Surface Switcher!
  const swallowCard = page.locator("#click-swallow-card");
  assert.equal(await swallowCard.isVisible(), true, "Click-swallow diagnostic card must be visible");
  const kbBand = page.locator(".keyboard-inset-band");
  assert.equal(await kbBand.isVisible(), true, "Explicit Keyboard inset band must be visible");
  const pwdText = await page.locator('.node-box[data-node-id="95"]').textContent();
  assert.ok(pwdText.includes("REDACTED (no length)"), `Expected REDACTED (no length) on password input, got: ${pwdText}`);
  assert.equal(await page.locator(".surface-tab").count(), 2, "Expected 2 surfaces in Surface Switcher");

  await page.waitForTimeout(100);
  await page.screenshot({
    path: path.join(artifactsDir, "v3-01-light-swallow-keyboard.png"),
    fullPage: false,
  });

  // 2. Switch to Surface #2 (Floating Panel) via Surface Switcher tab!
  await page.click('.surface-tab[data-surface-id="2"]');
  await page.waitForTimeout(100);
  const s2BtnText = await page.locator('.node-box[data-node-id="4"]').textContent();
  assert.ok(s2BtnText.includes("Sync Probe"), `Surface #2 node #4 must be isolated Sync Probe, got: ${s2BtnText}`);
  await page.screenshot({
    path: path.join(artifactsDir, "v3-02-surface2-floating.png"),
    fullPage: false,
  });

  // Switch back to Surface #1
  await page.click('.surface-tab[data-surface-id="1"]');
  await page.waitForTimeout(80);

  // 3. Tree Outline + Search focus + Collapse toggle + Empty state + Offscreen filter + Ghost outline
  await page.click("#tab-tree");
  await page.waitForSelector("#tree-outline-list");
  assert.equal(
    await page.locator("#inspector-scroll").evaluate((el) => el.classList.contains("is-tree-mode")),
    true,
    "#inspector-scroll must have .is-tree-mode when Tree tab is active"
  );

  // 3a. Collapse toggle must hide descendants without changing selected node, then expand back
  const initialRowCount = await page.locator("#tree-outline-list .tree-row").count();
  assert.ok(initialRowCount > 1, `Expected multiple tree rows, got ${initialRowCount}`);
  const selectedBeforeCollapse = await page.evaluate(() => window.__nshReplayApp.selectedNodeId);
  const firstToggle = page.locator("#tree-outline-list .tree-caret.is-toggle").first();
  assert.equal(await firstToggle.count(), 1, "Expected at least one collapsible parent caret");
  await firstToggle.click();
  await page.waitForTimeout(40);
  const collapsedRowCount = await page.locator("#tree-outline-list .tree-row").count();
  assert.ok(
    collapsedRowCount < initialRowCount,
    `Collapsing parent must hide descendants (${collapsedRowCount} < ${initialRowCount})`
  );
  assert.equal(
    await page.evaluate(() => window.__nshReplayApp.selectedNodeId),
    selectedBeforeCollapse,
    "Clicking collapse caret must not change selectedNodeId"
  );
  await page.locator("#tree-outline-list .tree-caret.is-toggle").first().click();
  await page.waitForTimeout(40);
  assert.equal(
    await page.locator("#tree-outline-list .tree-row").count(),
    initialRowCount,
    "Expanding parent must restore original tree row count"
  );

  // 3b. Continuous multi-character typing in .tree-search-input must keep focus and DOM identity
  const searchInput = page.locator(".tree-search-input");
  await searchInput.click();
  await page.evaluate(() => {
    window.__treeSearchInputRef = document.querySelector(".tree-search-input");
  });
  await page.keyboard.type("70", { delay: 15 });
  await page.waitForTimeout(40);
  const searchCheck = await page.evaluate(() => {
    const input = document.querySelector(".tree-search-input");
    return {
      sameNode: input === window.__treeSearchInputRef,
      focused: document.activeElement === input,
      value: input?.value ?? "",
    };
  });
  assert.equal(searchCheck.sameNode, true, ".tree-search-input DOM node must remain mounted across typing");
  assert.equal(searchCheck.focused, true, ".tree-search-input must keep focus across multi-character typing");
  assert.equal(searchCheck.value, "70", "Expected full typed query '70'");
  assert.equal(
    await page.locator('.tree-row[data-tree-node-id="70"]').count(),
    1,
    "Searching '70' must show node #70"
  );

  // 3c. Empty state + reset button
  await page.keyboard.type("_no_match_xyz", { delay: 10 });
  await page.waitForTimeout(40);
  const emptyFocusCheck = await page.evaluate(() => ({
    sameNode: document.querySelector(".tree-search-input") === window.__treeSearchInputRef,
    focused: document.activeElement === window.__treeSearchInputRef,
    value: document.querySelector(".tree-search-input")?.value ?? "",
  }));
  assert.equal(emptyFocusCheck.sameNode, true, ".tree-search-input must remain mounted when entering empty state");
  assert.equal(emptyFocusCheck.focused, true, ".tree-search-input must remain focused when entering empty state");
  assert.equal(emptyFocusCheck.value, "70_no_match_xyz");
  assert.equal(await page.locator("#tree-outline-list .tree-empty").isVisible(), true, "Empty state panel must be visible");
  assert.equal(await page.locator("#tree-outline-list .tree-row").count(), 0, "Zero tree rows expected for unmatched query");
  await page.evaluate(() => {
    const input = document.querySelector(".tree-search-input");
    input.focus();
    document.querySelector("#tree-outline-list .tree-empty button").click();
  });
  await page.waitForTimeout(40);
  assert.equal(await searchInput.inputValue(), "", "Empty-state reset must clear search input");
  assert.equal(
    await page.evaluate(() => window.__nshReplayApp.treeFilter),
    "all",
    "Empty-state reset must reset treeFilter to 'all'"
  );
  assert.equal(
    await page.locator("#tree-outline-list .tree-row").count(),
    initialRowCount,
    "Empty-state reset must restore all tree rows"
  );

  // 3d. Offscreen filter + Ghost outline
  await page.click('.filter-pill[data-tree-filter="offscreen"]');
  await page.waitForTimeout(80);
  const row70 = page.locator('.tree-row[data-tree-node-id="70"]');
  assert.equal(await row70.count(), 1, "Offscreen filter must show reply #70");
  await row70.click();
  await page.waitForTimeout(80);
  await page.screenshot({
    path: path.join(artifactsDir, "v3-04-tree-offscreen.png"),
    fullPage: false,
  });

  // 4. Dark mode + Scroll swipe trail frame
  await page.click("#btn-tree-open-detail");
  assert.equal(
    await page.locator("#inspector-scroll").evaluate((el) => el.classList.contains("is-tree-mode")),
    false,
    "#inspector-scroll must remove .is-tree-mode when returning to Inspector tab"
  );
  await page.click("#btn-offscreen-ghosts");
  await page.click("#btn-theme");
  await page.evaluate(() => {
    const app = window.__nshReplayApp;
    const scIdx = app.engine.events.findIndex((e) => e.kind === "scroll" && e.final === true);
    if (scIdx >= 0) {
      app.seekToIndex(scIdx);
      app.selectNode(70);
    }
  });
  await page.waitForTimeout(100);
  await page.screenshot({
    path: path.join(artifactsDir, "v3-03-dark-trails-scroll.png"),
    fullPage: false,
  });

  // 5. Switch to Demo 3: Dev Trace L3 sample
  await page.click("#btn-theme");
  await page.selectOption("#session-select", "demo-v3-trace-l3");
  await page.waitForTimeout(100);
  const l3Meta = await page.locator("#meta-strip").textContent();
  assert.ok(l3Meta.includes("Dev Trace L3"), `Expected Dev Trace L3 badge, got: ${l3Meta}`);
  await page.screenshot({
    path: path.join(artifactsDir, "v3-05-dev-trace-l3.png"),
    fullPage: false,
  });

  // 6. Import v3 .nshrec.zst & legacy v2 .nshrec.zst offline!
  await page.setInputFiles("#file-input", demoZstPath);
  await page.waitForTimeout(120);
  assert.ok((await page.locator("#meta-format-pill").textContent()).includes(".nshrec.zst"));

  if (fs.existsSync(legacyZstPath)) {
    await page.setInputFiles("#file-input", legacyZstPath);
    await page.waitForTimeout(120);
    const legMeta = await page.locator("#meta-strip").textContent();
    assert.ok(legMeta.includes("Legacy v2"), `Expected Legacy v2 badge on v2 import, got: ${legMeta}`);
    await page.screenshot({
      path: path.join(artifactsDir, "v3-06-legacy-v2-compat.png"),
      fullPage: false,
    });
  }

  // 7. Standalone HTML export check
  await page.selectOption("#session-select", "demo-v3-diag");
  await page.waitForTimeout(80);
  const dlPromise = page.waitForEvent("download");
  await page.click("#btn-export-html");
  const dl = await dlPromise;
  const exportedTmp = path.join(os.tmpdir(), `nsh-replay-v3-exported-${Date.now()}.html`);
  await dl.saveAs(exportedTmp);
  const exportedHtml = fs.readFileSync(exportedTmp, "utf8");
  assert.ok(exportedHtml.includes("default-src 'none'"));
  assert.ok(!exportedHtml.includes("CANARY_SUPER_LOOI_PRIVATE_KEY_90210"));
  fs.unlinkSync(exportedTmp);

  // 8. Keyboard shortcuts, timeline slider focus/ARIA, input suppression, and cleared-engine safety
  const expectedTitleIds = [
    "#btn-play",
    "#btn-speed-05",
    "#btn-speed-1",
    "#btn-speed-2",
    "#btn-skip-inactive",
    "#btn-prev-batch",
    "#btn-next-batch",
    "#btn-bookmark-jump",
  ];
  for (const sel of expectedTitleIds) {
    const title = await page.locator(sel).getAttribute("title");
    assert.ok(title && title.length > 0, `Expected shortcut hint title on ${sel}`);
  }

  const tracksWrap = page.locator("#tracks-wrap");
  assert.equal(await tracksWrap.getAttribute("tabindex"), "0", "#tracks-wrap must be focusable");
  assert.equal(await tracksWrap.getAttribute("role"), "slider", "#tracks-wrap must have role=slider");
  assert.ok((await tracksWrap.getAttribute("aria-label"))?.length > 0, "#tracks-wrap must have aria-label");
  await tracksWrap.focus();
  assert.equal(
    await page.evaluate(() => document.activeElement?.id),
    "tracks-wrap",
    "#tracks-wrap must accept keyboard focus"
  );

  const initialState = await page.evaluate(() => ({
    idx: window.__nshReplayApp.currentIdx,
    total: window.__nshReplayApp.engine.events.length,
    ariaMin: document.getElementById("tracks-wrap").getAttribute("aria-valuemin"),
    ariaMax: document.getElementById("tracks-wrap").getAttribute("aria-valuemax"),
    ariaNow: document.getElementById("tracks-wrap").getAttribute("aria-valuenow"),
  }));
  assert.equal(initialState.ariaMin, "0");
  assert.equal(initialState.ariaMax, String(initialState.total - 1));
  assert.equal(initialState.ariaNow, String(initialState.idx));

  // Home / End / ArrowRight / ArrowLeft
  await page.keyboard.press("Home");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.currentIdx), 0, "Home must seek to index 0");
  assert.equal(await tracksWrap.getAttribute("aria-valuenow"), "0");

  await page.keyboard.press("ArrowRight");
  const afterRight = await page.evaluate(() => window.__nshReplayApp.currentIdx);
  assert.ok(afterRight > 0, `ArrowRight must advance structural frame, got ${afterRight}`);
  assert.equal(await tracksWrap.getAttribute("aria-valuenow"), String(afterRight));

  await page.keyboard.press("ArrowLeft");
  const afterLeft = await page.evaluate(() => window.__nshReplayApp.currentIdx);
  assert.ok(afterLeft < afterRight, `ArrowLeft must step back structural frame, got ${afterLeft} vs ${afterRight}`);

  await page.keyboard.press("End");
  assert.equal(
    await page.evaluate(() => window.__nshReplayApp.currentIdx),
    initialState.total - 1,
    "End must seek to last event"
  );
  assert.equal(await tracksWrap.getAttribute("aria-valuenow"), String(initialState.total - 1));

  // B jumps to next bookmark
  await page.keyboard.press("Home");
  await page.keyboard.press("b");
  const bookmarkIdx = await page.evaluate(() => window.__nshReplayApp.currentIdx);
  const expectedBookmarkIdx = await page.evaluate(() => window.__nshReplayApp.engine.bookmarks[0]?.idx ?? -1);
  assert.equal(bookmarkIdx, expectedBookmarkIdx, "B must jump to next bookmark");

  // 1 / 2 / 3 switch playback speed and sync active button state
  await page.keyboard.press("1");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.speed), 0.5);
  assert.equal(await page.locator("#btn-speed-05").evaluate((el) => el.classList.contains("btn-active")), true);
  await page.keyboard.press("3");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.speed), 2);
  assert.equal(await page.locator("#btn-speed-2").evaluate((el) => el.classList.contains("btn-active")), true);
  await page.keyboard.press("2");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.speed), 1);
  assert.equal(await page.locator("#btn-speed-1").evaluate((el) => el.classList.contains("btn-active")), true);

  // Modifier keys must be ignored
  await page.keyboard.press("Control+1");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.speed), 1, "Ctrl+1 must be ignored");

  // S toggles skipInactive
  const skipBefore = await page.evaluate(() => window.__nshReplayApp.skipInactive);
  await page.keyboard.press("s");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.skipInactive), !skipBefore, "S must toggle skipInactive");
  await page.keyboard.press("S");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.skipInactive), skipBefore, "Shift+S must toggle skipInactive back");

  // Space toggles play/pause without double-toggling when #btn-play is focused
  await page.keyboard.press("Home");
  await page.locator("#btn-play").focus();
  await page.keyboard.press("Space");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.playing), true, "Space on focused #btn-play must start playback once");
  await page.keyboard.press("Space");
  assert.equal(await page.evaluate(() => window.__nshReplayApp.playing), false, "Second Space on focused #btn-play must pause playback once");

  // Shortcuts must be suppressed when focus is inside #session-select
  await page.keyboard.press("Home");
  await page.locator("#session-select").focus();
  const stateBeforeSelect = await page.evaluate(() => ({
    playing: window.__nshReplayApp.playing,
    speed: window.__nshReplayApp.speed,
    skipInactive: window.__nshReplayApp.skipInactive,
    idx: window.__nshReplayApp.currentIdx,
  }));
  await page.keyboard.press("1");
  await page.keyboard.press("s");
  await page.keyboard.press("b");
  const stateAfterSelect = await page.evaluate(() => ({
    playing: window.__nshReplayApp.playing,
    speed: window.__nshReplayApp.speed,
    skipInactive: window.__nshReplayApp.skipInactive,
    idx: window.__nshReplayApp.currentIdx,
  }));
  assert.deepEqual(stateAfterSelect, stateBeforeSelect, "Shortcuts must be ignored when #session-select is focused");

  // Shortcuts must be suppressed when focus is inside .tree-search
  await page.click("#tab-tree");
  await page.waitForSelector(".tree-search");
  const stateBeforeSearch = await page.evaluate(() => ({
    playing: window.__nshReplayApp.playing,
    speed: window.__nshReplayApp.speed,
    skipInactive: window.__nshReplayApp.skipInactive,
    idx: window.__nshReplayApp.currentIdx,
  }));
  for (const key of ["1", "s", "b", "Space", "ArrowRight"]) {
    await page.locator(".tree-search").focus();
    await page.keyboard.press(key);
  }
  const stateAfterSearch = await page.evaluate(() => ({
    playing: window.__nshReplayApp.playing,
    speed: window.__nshReplayApp.speed,
    skipInactive: window.__nshReplayApp.skipInactive,
    idx: window.__nshReplayApp.currentIdx,
  }));
  assert.deepEqual(stateAfterSearch, stateBeforeSearch, "Shortcuts must be ignored when .tree-search is focused");

  // Clearing session (#btn-clear) must guard null engine on all shortcuts and reset slider ARIA
  await page.click("#btn-clear");
  await tracksWrap.focus();
  for (const key of ["Space", "ArrowLeft", "ArrowRight", "Home", "End", "1", "2", "3", "s", "b"]) {
    await page.keyboard.press(key);
  }
  assert.equal(await tracksWrap.getAttribute("aria-valuemax"), "0");
  assert.equal(await tracksWrap.getAttribute("aria-valuenow"), "0");

  assert.equal(externalRequests.length, 0, `External requests blocked: ${externalRequests.join(", ")}`);
  assert.equal(consoleErrors.length, 0, `Console errors: ${consoleErrors.join("; ")}`);
  assert.equal(pageErrors.length, 0, `Page errors: ${pageErrors.join("; ")}`);

  await browser.close();
  console.log(
    `[Chromium v3 Smoke PASS] 0 external requests, 0 console/page errors, 6 v3 screenshots saved to ${artifactsDir}`
  );
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
