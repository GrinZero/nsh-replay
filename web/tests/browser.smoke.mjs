import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "../..");
const htmlPath = path.join(rootDir, "nsh-replay.html");
const demoPath = path.join(rootDir, "demo.nshrec.json");
const realZstPath = path.join(rootDir, "real-macos-demo.nshrec.zst");
const artifactsDir = path.join(rootDir, "artifacts");

function findCachedChromium() {
  const cacheRoot = path.join(os.homedir(), "Library", "Caches", "ms-playwright");
  if (!fs.existsSync(cacheRoot)) return undefined;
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
    ];
    for (const c of candidates) {
      if (fs.existsSync(c)) return c;
    }
  }
  return undefined;
}

async function loadPlaywrightCore() {
  try {
    return await import("playwright-core");
  } catch {
    // Fallback to global npx cache when run without local node_modules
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
  assert.ok(fs.existsSync(realZstPath), `Missing compressed trace at ${realZstPath}`);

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
  page.on("pageerror", (err) => {
    pageErrors.push(String(err));
  });

  const fileUrl = pathToFileURL(htmlPath).href;
  await page.goto(fileUrl, { waitUntil: "load" });
  await page.waitForSelector(".device-screen");

  // 1. Verify initial state lands at QA bookmark (5.10 s) with keyboard inset & offscreen reply
  const initialTime = await page.locator("#time-readout").textContent();
  assert.ok(initialTime.includes("5.10 s"), `Expected initial stop at 5.10 s bookmark, got: ${initialTime}`);
  const kbVisible = await page.locator(".keyboard-inset-band").isVisible();
  assert.equal(kbVisible, true, "Expected System Keyboard Inset band visible at 5.10 s");
  assert.ok((await page.locator(".trail-svg").count()) > 0, "Expected smooth interaction trail SVG on canvas");

  // Screenshot 1: Clean Light mode main UI at bookmark
  await page.evaluate(() => {
    window.__nshReplayApp.selectNode(53);
  });
  await page.waitForTimeout(80);
  await page.screenshot({
    path: path.join(artifactsDir, "01-light-main.png"),
    fullPage: false,
  });

  // 2. Tree Outline + Quick Filters + Bidirectional Linkage (Light mode)
  await page.click("#tab-tree");
  await page.waitForSelector("#tree-outline-list");
  // Click node #40 (MaskSubtree) on canvas -> verify tree row #40 becomes selected
  await page.click('.node-box[data-node-id="40"]');
  await page.waitForTimeout(60);
  const selectedRow40 = await page.locator('.tree-row[data-tree-node-id="40"].is-selected').count();
  assert.equal(selectedRow40, 1, "Canvas click must highlight matching row in Tree Outline");

  // Filter by "视口外" capsule -> click offscreen card #70 in tree -> verify canvas selects #70 & reveals ghost
  await page.click('.filter-pill[data-tree-filter="offscreen"]');
  await page.waitForTimeout(60);
  const row70 = page.locator('.tree-row[data-tree-node-id="70"]');
  assert.equal(await row70.count(), 1, "Offscreen filter must surface reply card #70");
  await row70.click();
  await page.waitForTimeout(80);
  const selectedBarText = await page.locator("#tree-selected-bar").textContent();
  assert.ok(selectedBarText.includes("#70"), `Expected tree mini-detail to show #70, got: ${selectedBarText}`);

  // Capture Tree Outline with active "视口外" filter + selected #70 highlighted on both tree & canvas!
  await page.waitForTimeout(80);
  await page.screenshot({
    path: path.join(artifactsDir, "13-tree-outline-light.png"),
    fullPage: false,
  });

  // Also verify "全部" filter restores all live nodes cleanly
  await page.click('.filter-pill[data-tree-filter="all"]');
  await page.waitForTimeout(60);
  assert.ok((await page.locator(".tree-row").count()) >= 20, "All filter restores full DFS tree");

  // Return to Property Inspector tab via tree mini-detail button & reset ghosts
  await page.click("#btn-tree-open-detail");
  await page.click("#btn-offscreen-ghosts");
  await page.waitForTimeout(60);

  // 3. Offscreen ghost overlay + clip boxes screenshot
  await page.click("#btn-offscreen-ghosts");
  await page.click("#btn-clip-boxes");
  const card70 = page.locator('.ghost-offscreen-box[data-node-id="70"]');
  assert.ok((await card70.count()) > 0, "Expected offscreen ghost card #70 in DOM");
  await card70.click({ force: true });
  await page.waitForTimeout(100);
  await page.screenshot({
    path: path.join(artifactsDir, "03-keyboard-inset-offscreen.png"),
    fullPage: false,
  });
  await page.click("#btn-clip-boxes");
  await page.click("#btn-offscreen-ghosts");

  // 4. Select ephemeral node #80 and copy summary
  await page.evaluate(() => {
    window.__nshReplayApp.selectNode(80);
  });
  await page.click("#btn-copy-summary");
  await page.waitForTimeout(120);
  const summary = await page.locator("#btn-copy-summary").getAttribute("data-last-summary");
  assert.ok(summary && summary.includes("NSH Replay v2.0"), `Unexpected summary: ${summary}`);
  assert.ok(!summary.includes("CANARY_SUPER_LOOI_PRIVATE_KEY_90210"), "Secret leaked in summary!");
  await page.screenshot({
    path: path.join(artifactsDir, "04-bookmark-inspector-selected.png"),
    fullPage: false,
  });

  await page.evaluate(() => {
    document.getElementById("toast-msg").classList.remove("is-visible");
  });

  // 5. Dark mode: Swipe / Scroll / Click Trails screenshot + toggle verification
  await page.click("#btn-theme");
  const theme = await page.evaluate(() => document.documentElement.getAttribute("data-theme"));
  assert.equal(theme, "dark");

  // Seek to inertial scroll end frame (t = 6.42s) where pointer swipe trail + scroll chevron + cursor shine!
  await page.evaluate(() => {
    const app = window.__nshReplayApp;
    const scIdx = app.engine.events.findIndex((e) => e.kind === "scroll" && e.final === true);
    if (scIdx >= 0) {
      app.seekToIndex(scIdx);
      app.selectNode(70);
    }
  });
  await page.waitForTimeout(100);
  assert.ok((await page.locator(".trail-svg").count()) > 0, "Expected trail SVG at scroll frame");
  assert.ok((await page.locator(".scroll-trail-badge").count()) > 0, "Expected scroll trail badge");
  await page.screenshot({
    path: path.join(artifactsDir, "14-trails-dark.png"),
    fullPage: false,
  });

  // Verify toggling "交互轨迹" hides and restores the SVG trail layer cleanly
  await page.click("#btn-trails");
  assert.equal(await page.locator(".trail-svg").count(), 0, "Toggling trails OFF must remove .trail-svg");
  await page.click("#btn-trails");
  assert.equal(await page.locator(".trail-svg").count(), 1, "Toggling trails ON must restore .trail-svg");

  // 6. Dark mode unapplied commit #11 (node #85) & evidence gap screenshots
  await page.evaluate(() => {
    const app = window.__nshReplayApp;
    const unappliedIdx = app.engine.events.findIndex(
      (e) => e.kind === "commit" && e.ops.some((op) => op.op === "create" && op.id === 85)
    );
    if (unappliedIdx >= 0) {
      app.seekToIndex(unappliedIdx);
      app.selectNode(85);
    }
  });
  await page.waitForTimeout(100);
  await page.screenshot({
    path: path.join(artifactsDir, "02-dark-main.png"),
    fullPage: false,
  });

  await page.evaluate(() => {
    const app = window.__nshReplayApp;
    const gapIdx = app.engine.gapRanges[0].startIdx;
    app.seekToIndex(gapIdx);
  });
  await page.waitForTimeout(100);
  assert.equal(await page.locator(".gap-canvas-overlay").isVisible(), true);
  await page.screenshot({
    path: path.join(artifactsDir, "05-evidence-gap.png"),
    fullPage: false,
  });

  // 7. Switch back to Light mode & import real compressed `.nshrec.zst` offline!
  await page.click("#btn-theme");
  await page.setInputFiles("#file-input", realZstPath);
  await page.waitForTimeout(140);
  const zstMeta = await page.locator("#meta-format-pill").textContent();
  assert.ok(zstMeta && zstMeta.includes(".nshrec.zst"), `Expected .nshrec.zst meta pill, got: ${zstMeta}`);

  // Seek to real macOS scroll frame so imported .nshrec.zst screenshot shows real macOS UI + scroll trail + Zstd pill!
  await page.evaluate(() => {
    const app = window.__nshReplayApp;
    const scIdx = app.engine.events.findIndex((e) => e.kind === "scroll" && e.y > 100);
    if (scIdx >= 0) {
      app.seekToIndex(scIdx);
    }
    document.getElementById("toast-msg").classList.remove("is-visible");
  });
  await page.waitForTimeout(120);
  await page.screenshot({
    path: path.join(artifactsDir, "12-zst-import-main.png"),
    fullPage: false,
  });

  // 8. Trigger "导出独立回放包 (.html)" download and verify the exported file plays 100% offline!
  const downloadPromise = page.waitForEvent("download");
  await page.click("#btn-export-html");
  const download = await downloadPromise;
  const exportedTmp = path.join(os.tmpdir(), `nsh-replay-exported-${Date.now()}.html`);
  await download.saveAs(exportedTmp);
  const exportedContent = fs.readFileSync(exportedTmp, "utf8");
  assert.ok(exportedContent.includes("default-src 'none'"), "Exported HTML must enforce zero-network CSP");
  assert.ok(!exportedContent.includes("CANARY_SUPER_LOOI_PRIVATE_KEY_90210"), "Exported HTML must never leak secrets");

  const exportedPage = await context.newPage();
  const exportedErrors = [];
  exportedPage.on("console", (m) => { if (m.type() === "error") exportedErrors.push(m.text()); });
  exportedPage.on("pageerror", (e) => exportedErrors.push(String(e)));
  await exportedPage.goto(pathToFileURL(exportedTmp).href, { waitUntil: "load" });
  await exportedPage.waitForSelector(".device-screen");
  const exportedNodes = await exportedPage.locator(".node-box").count();
  assert.ok(exportedNodes > 5, `Exported standalone HTML must render UI nodes, found ${exportedNodes}`);
  assert.equal(exportedErrors.length, 0, `Exported HTML had errors: ${exportedErrors.join("; ")}`);
  await exportedPage.close();
  fs.unlinkSync(exportedTmp);

  // 9. Verify importing plain .nshrec.json still works seamlessly
  await page.setInputFiles("#file-input", demoPath);
  await page.waitForTimeout(100);
  const importedOption = await page.locator("#session-select").inputValue();
  assert.ok(importedOption.startsWith("local:"), `Expected local imported session, got: ${importedOption}`);

  assert.equal(externalRequests.length, 0, `Unexpected external network requests: ${externalRequests.join(", ")}`);
  assert.equal(consoleErrors.length, 0, `Console errors detected: ${consoleErrors.join("; ")}`);
  assert.equal(pageErrors.length, 0, `Page errors detected: ${pageErrors.join("; ")}`);

  await browser.close();
  console.log(
    `[Chromium Smoke PASS] 0 external requests, 0 console/page errors, standalone export verified, 8 screenshots written to ${artifactsDir}`
  );
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
