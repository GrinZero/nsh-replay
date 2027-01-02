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
const artifactsDir = process.env.NSH_REPLAY_ARTIFACTS_DIR
  ? path.resolve(process.env.NSH_REPLAY_ARTIFACTS_DIR)
  : process.env.CI
    ? path.join(os.tmpdir(), "nsh-replay-smoke-artifacts")
    : path.join(rootDir, "artifacts");

function getPlaywrightCacheRoots() {
  const roots = [];
  const customPath = process.env.PLAYWRIGHT_BROWSERS_PATH?.trim();
  if (customPath && customPath !== "0") {
    roots.push(path.resolve(customPath));
  }

  const home = os.homedir();
  if (process.platform === "darwin") {
    roots.push(path.join(home, "Library", "Caches", "ms-playwright"));
  } else if (process.platform === "win32") {
    if (process.env.LOCALAPPDATA) {
      roots.push(path.join(process.env.LOCALAPPDATA, "ms-playwright"));
    }
    roots.push(path.join(home, "AppData", "Local", "ms-playwright"));
  } else {
    if (process.env.XDG_CACHE_HOME) {
      roots.push(path.join(process.env.XDG_CACHE_HOME, "ms-playwright"));
    }
    roots.push(path.join(home, ".cache", "ms-playwright"));
  }

  return [...new Set(roots)];
}

function getChromiumCandidatePaths(cacheRoot, dir) {
  if (process.platform === "darwin") {
    return [
      path.join(cacheRoot, dir, "chrome-mac-arm64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"),
      path.join(cacheRoot, dir, "chrome-mac-x64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"),
      path.join(cacheRoot, dir, "chrome-mac", "Chromium.app", "Contents", "MacOS", "Chromium"),
      path.join(cacheRoot, dir, "chrome-mac-arm64", "Chromium.app", "Contents", "MacOS", "Chromium"),
      path.join(cacheRoot, dir, "chrome-mac-x64", "Chromium.app", "Contents", "MacOS", "Chromium"),
    ];
  }
  if (process.platform === "win32") {
    return [
      path.join(cacheRoot, dir, "chrome-win64", "chrome.exe"),
      path.join(cacheRoot, dir, "chrome-win", "chrome.exe"),
    ];
  }
  return [
    path.join(cacheRoot, dir, "chrome-linux64", "chrome"),
    path.join(cacheRoot, dir, "chrome-linux", "chrome"),
  ];
}

function findCachedChromium() {
  const envExecutable = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH?.trim();
  if (envExecutable && fs.existsSync(envExecutable)) {
    return envExecutable;
  }

  for (const cacheRoot of getPlaywrightCacheRoots()) {
    if (!fs.existsSync(cacheRoot)) continue;
    const dirs = fs
      .readdirSync(cacheRoot)
      .filter((d) => d.startsWith("chromium-"))
      .sort((a, b) => {
        const revA = Number.parseInt(a.slice("chromium-".length), 10) || 0;
        const revB = Number.parseInt(b.slice("chromium-".length), 10) || 0;
        return revB - revA;
      });
    for (const dir of dirs) {
      for (const candidate of getChromiumCandidatePaths(cacheRoot, dir)) {
        if (fs.existsSync(candidate)) return candidate;
      }
    }
  }
  if (fs.existsSync("/usr/bin/google-chrome")) return "/usr/bin/google-chrome";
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

  // 1b. Mobile placeholder badge contrast (#ede9fe on dark #0b0e14 screen)
  const mobileBadge = page.locator(".device-screen:not(.is-desktop) .node-placeholder-badge").first();
  assert.equal(await mobileBadge.isVisible(), true, "Mobile redacted subtree placeholder badge must be visible");
  const mobileBadgeColor = await mobileBadge.evaluate((el) => getComputedStyle(el).color);
  assert.equal(
    mobileBadgeColor,
    "rgb(237, 233, 254)",
    `Expected light lavender (#ede9fe) badge text on dark mobile screen, got: ${mobileBadgeColor}`
  );

  // 1c. Clip overlay toggle renders styled .clip-overlay-box elements
  assert.equal(await page.locator(".clip-overlay-box").count(), 0, "Clip overlay should be hidden by default");
  await page.click("#btn-clip-boxes");
  await page.waitForTimeout(80);
  const clipCount = await page.locator(".clip-overlay-box").count();
  assert.ok(clipCount > 0, `Expected .clip-overlay-box elements after clicking #btn-clip-boxes, got: ${clipCount}`);
  assert.equal(await page.locator(".clip-box-overlay").count(), 0, "Legacy .clip-box-overlay class must not be used");
  const clipStyle = await page.locator(".clip-overlay-box").first().evaluate((el) => {
    const cs = getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    return {
      position: cs.position,
      pointerEvents: cs.pointerEvents,
      zIndex: cs.zIndex,
      width: rect.width,
      height: rect.height,
    };
  });
  assert.equal(clipStyle.position, "absolute", "Clip overlay must be absolutely positioned");
  assert.equal(clipStyle.pointerEvents, "none", "Clip overlay must not intercept pointer events");
  assert.equal(clipStyle.zIndex, "480", "Clip overlay must use z-index 480");
  assert.ok(clipStyle.width > 0 && clipStyle.height > 0, "Clip overlay must have non-zero dimensions");
  await page.click("#btn-clip-boxes");
  await page.waitForTimeout(60);
  assert.equal(await page.locator(".clip-overlay-box").count(), 0, "Clip overlay must hide when toggled off");

  // 1d. Selection overlay box renders for selected node and clears when deselected or switching surface
  assert.equal(await page.locator(".selection-overlay-box").count(), 0, "No selection overlay before selecting a node");
  await page.click('.node-box[data-node-id="95"]');
  await page.waitForTimeout(60);
  const selOverlay = page.locator(".selection-overlay-box");
  assert.equal(await selOverlay.count(), 1, "Expected exactly 1 .selection-overlay-box after selecting node #95");
  assert.equal(await selOverlay.isVisible(), true, ".selection-overlay-box must be visible");
  const selStyle = await selOverlay.evaluate((el) => {
    const cs = getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    return {
      position: cs.position,
      pointerEvents: cs.pointerEvents,
      zIndex: cs.zIndex,
      width: rect.width,
      height: rect.height,
    };
  });
  assert.equal(selStyle.position, "absolute", "Selection overlay must be absolutely positioned");
  assert.equal(selStyle.pointerEvents, "none", "Selection overlay must not intercept pointer events");
  assert.equal(selStyle.zIndex, "680", "Selection overlay must render above child nodes at z-index 680");
  assert.ok(selStyle.width > 0 && selStyle.height > 0, "Selection overlay must have non-zero dimensions");

  // Selecting root or clearing selection must not render .selection-overlay-box
  await page.evaluate(() => {
    window.__nshReplayApp.selectNode(1);
  });
  await page.waitForTimeout(40);
  assert.equal(await page.locator(".selection-overlay-box").count(), 0, "Root node must not render .selection-overlay-box");
  await page.evaluate(() => {
    window.__nshReplayApp.selectNode(null);
  });
  await page.waitForTimeout(40);
  assert.equal(await page.locator(".selection-overlay-box").count(), 0, "Clearing selection must remove .selection-overlay-box");

  await page.waitForTimeout(100);
  await page.screenshot({
    path: path.join(artifactsDir, "v3-01-light-swallow-keyboard.png"),
    fullPage: false,
  });

  // 2. Switch to Surface #2 (Floating Panel) via Surface Switcher tab!
  await page.click('.node-box[data-node-id="95"]');
  await page.waitForTimeout(40);
  assert.equal(await page.locator(".selection-overlay-box").count(), 1, "Selection overlay active before switching surface");
  await page.click('.surface-tab[data-surface-id="2"]');
  await page.waitForTimeout(100);
  assert.equal(await page.locator(".selection-overlay-box").count(), 0, "Switching surface must clear .selection-overlay-box");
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
  assert.equal(
    await page.locator(".selection-overlay-box").count(),
    1,
    "Selecting offscreen/clipped node #70 from Tree Outline must render .selection-overlay-box"
  );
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
    const prevIdx = await page.evaluate(() => {
      const app = window.__nshReplayApp;
      const prev = app.currentIdx;
      app.seekToIndex(1);
      return prev;
    });
    await page.waitForTimeout(60);
    const desktopBadge = page.locator(".device-screen.is-desktop .node-placeholder-badge").first();
    assert.equal(await desktopBadge.isVisible(), true, "Desktop redacted subtree placeholder badge must be visible");
    const desktopBadgeColor = await desktopBadge.evaluate((el) => getComputedStyle(el).color);
    assert.equal(
      desktopBadgeColor,
      "rgb(76, 29, 149)",
      `Expected dark purple (#4c1d95) badge text on light desktop screen, got: ${desktopBadgeColor}`
    );
    await page.evaluate((idx) => {
      window.__nshReplayApp.seekToIndex(idx);
    }, prevIdx);
    await page.waitForTimeout(60);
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
