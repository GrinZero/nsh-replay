import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "../..");
const htmlPath = path.join(rootDir, "nsh-replay.html");
const demoPath = path.join(rootDir, "demo.nshrec.json");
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

async function run() {
  const { chromium } = await import("playwright-core");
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
  });

  const externalRequests = [];
  await context.route("**/*", (route) => {
    const url = route.request().url();
    if (url.startsWith("file://") || url.startsWith("data:")) {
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

  // Screenshot 1: Clean Light mode main UI at bookmark (select visible Agent #1 bubble #53 for crisp overview)
  await page.evaluate(() => {
    window.__nshReplayApp.selectedNodeId = 53;
    window.__nshReplayApp._renderAll();
  });
  await page.waitForTimeout(80);
  await page.screenshot({
    path: path.join(artifactsDir, "01-light-main.png"),
    fullPage: false,
  });

  // 2. Enable offscreen ghost overlay + clip boxes + select offscreen reply card #70 below keyboard!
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

  // 3. Select ephemeral node #80 (has Create -> Remove -> Delete lifecycle history!) and copy summary
  await page.evaluate(() => {
    window.__nshReplayApp.selectedNodeId = 80;
    window.__nshReplayApp._renderAll();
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

  // Hide toast before taking clean dark-mode & gap screenshots
  await page.evaluate(() => {
    document.getElementById("toast-msg").classList.remove("is-visible");
  });

  // 4. Switch to Dark mode, step forward, test play/pause, capture unapplied commit #11 (node #85)
  await page.click("#btn-theme");
  const theme = await page.evaluate(() => document.documentElement.getAttribute("data-theme"));
  assert.equal(theme, "dark");

  await page.click("#btn-next-batch");
  await page.click("#btn-play");
  await page.waitForTimeout(200);
  await page.click("#btn-play");

  await page.evaluate(() => {
    const app = window.__nshReplayApp;
    const unappliedIdx = app.engine.events.findIndex(
      (e) => e.kind === "commit" && e.ops.some((op) => op.op === "create" && op.id === 85)
    );
    if (unappliedIdx >= 0) {
      app.seekToIndex(unappliedIdx);
      app.selectedNodeId = 85;
      app._renderAll();
    }
  });
  await page.waitForTimeout(120);
  await page.screenshot({
    path: path.join(artifactsDir, "02-dark-main.png"),
    fullPage: false,
  });

  // 5. Seek into the Evidence Gap region and verify explicit grey gap overlay (not static screen)
  await page.evaluate(() => {
    const app = window.__nshReplayApp;
    const gapIdx = app.engine.gapRanges[0].startIdx;
    app.seekToIndex(gapIdx);
  });
  await page.waitForTimeout(120);
  const gapOverlayVisible = await page.locator(".gap-canvas-overlay").isVisible();
  assert.equal(gapOverlayVisible, true, "Evidence gap overlay must be visible inside gap range");
  await page.screenshot({
    path: path.join(artifactsDir, "05-evidence-gap.png"),
    fullPage: false,
  });

  // 6. Test switching to Demo 2 (clean session) and importing local demo.nshrec.json
  await page.selectOption("#session-select", "demo-clean");
  await page.waitForTimeout(100);
  const metaTextClean = await page.locator("#meta-strip").textContent();
  assert.ok(metaTextClean.includes("完整会话"), `Expected clean demo pill, got: ${metaTextClean}`);

  await page.setInputFiles("#file-input", demoPath);
  await page.waitForTimeout(120);
  const importedOption = await page.locator("#session-select").inputValue();
  assert.ok(importedOption.startsWith("local:"), `Expected local imported session, got: ${importedOption}`);

  assert.equal(externalRequests.length, 0, `Unexpected external network requests: ${externalRequests.join(", ")}`);
  assert.equal(consoleErrors.length, 0, `Console errors detected: ${consoleErrors.join("; ")}`);
  assert.equal(pageErrors.length, 0, `Page errors detected: ${pageErrors.join("; ")}`);

  await browser.close();
  console.log(
    `[Chromium Smoke PASS] 0 external requests, 0 console/page errors, 5 screenshots written to ${artifactsDir}`
  );
}

run().catch((err) => {
  console.error(err);
  process.exit(1);
});
