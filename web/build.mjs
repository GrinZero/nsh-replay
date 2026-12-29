import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "..");

const templatePath = path.join(__dirname, "src", "template.html");
const cssPath = path.join(__dirname, "src", "styles.css");
const zstdPath = path.join(__dirname, "src", "zstd.mjs");
const enginePath = path.join(__dirname, "src", "engine.mjs");
const appPath = path.join(__dirname, "src", "app.mjs");

const demoMainPath = path.join(rootDir, "demo.nshrec.json");
const demoMainZstPath = path.join(rootDir, "demo.nshrec.zst");
const demoCleanPath = path.join(__dirname, "src", "demo-clean.nshrec.json");
const demoTraceL3Path = path.join(__dirname, "src", "demo-trace-l3.nshrec.json");
const demoLegacyV2Path = path.join(rootDir, "real-macos-demo.nshrec.json");
const demoLegacyV2ZstPath = path.join(rootDir, "real-macos-demo.nshrec.zst");

const template = fs.readFileSync(templatePath, "utf8");
const css = fs.readFileSync(cssPath, "utf8");
const zstdSrc = fs.readFileSync(zstdPath, "utf8");
const engineSrc = fs.readFileSync(enginePath, "utf8");
const appSrc = fs.readFileSync(appPath, "utf8");

// Inline zstd + engine + app cleanly into a single module script (zero external imports / network calls).
const strippedZstd = zstdSrc.replace(/^export\s+/gm, "");
const strippedEngine = engineSrc.replace(/^export\s+/gm, "");
const strippedApp = appSrc
  .replace(/^import\s+\{[\s\S]*?\}\s+from\s+["']\.\/(?:engine|zstd)\.mjs["'];?\s*/gm, "");
const bundledJs = `${strippedZstd}\n\n${strippedEngine}\n\n${strippedApp}`;

function buildFormatMeta(jsonPath, zstPath) {
  const prettyBytes = fs.statSync(jsonPath).size;
  if (zstPath && fs.existsSync(zstPath)) {
    const zstBytes = fs.statSync(zstPath).size;
    return {
      format: "embedded (zst avail)",
      compressedBytes: zstBytes,
      uncompressedBytes: prettyBytes,
      ratio: prettyBytes / Math.max(1, zstBytes),
      savingsPct: (1 - zstBytes / Math.max(1, prettyBytes)) * 100,
      decodeMs: null,
      crc32Hex: null,
    };
  }
  return {
    format: "embedded.json",
    compressedBytes: prettyBytes,
    uncompressedBytes: prettyBytes,
    ratio: 1,
    savingsPct: 0,
    decodeMs: null,
    crc32Hex: null,
  };
}

const demos = [];
if (fs.existsSync(demoMainPath)) {
  demos.push({
    key: "demo-v3-diag",
    label: "Demo 1 · v3.0 多窗口 / 遮罩吞点击 / 键盘遮挡 / 密码零长度",
    trace: JSON.parse(fs.readFileSync(demoMainPath, "utf8")),
    formatMeta: buildFormatMeta(demoMainPath, demoMainZstPath),
  });
}
if (fs.existsSync(demoCleanPath)) {
  demos.push({
    key: "demo-v3-clean",
    label: "Demo 2 · v3.0 多窗口无缺口对照会话",
    trace: JSON.parse(fs.readFileSync(demoCleanPath, "utf8")),
    formatMeta: buildFormatMeta(demoCleanPath, null),
  });
}
if (fs.existsSync(demoTraceL3Path)) {
  demos.push({
    key: "demo-v3-trace-l3",
    label: "Demo 3 · Dev Trace L3 (`nsh test --trace` 脱敏导入)",
    trace: JSON.parse(fs.readFileSync(demoTraceL3Path, "utf8")),
    formatMeta: buildFormatMeta(demoTraceL3Path, null),
  });
}
if (fs.existsSync(demoLegacyV2Path)) {
  demos.push({
    key: "demo-legacy-v2",
    label: "Demo 4 · Legacy v2 只读兼容样本 (real-macos-demo)",
    trace: JSON.parse(fs.readFileSync(demoLegacyV2Path, "utf8")),
    formatMeta: buildFormatMeta(demoLegacyV2Path, demoLegacyV2ZstPath),
  });
}

const safeDemosJson = JSON.stringify(demos).replace(/<\//g, "<\\/");
const demosScript = `window.__NSH_REPLAY_DEMOS__ = ${safeDemosJson};`;

const html = template
  .replace("/*__INLINE_CSS__*/", () => css)
  .replace("/*__INLINE_DEMOS__*/", () => demosScript)
  .replace("/*__INLINE_JS__*/", () => bundledJs);

const distDir = path.join(__dirname, "dist");
fs.mkdirSync(distDir, { recursive: true });
const distOut = path.join(distDir, "nsh-replay.html");
const rootOut = path.join(rootDir, "nsh-replay.html");

fs.writeFileSync(distOut, html, "utf8");
fs.writeFileSync(rootOut, html, "utf8");

console.log(
  `Built 100% offline v3.0 player: ${rootOut} (${(Buffer.byteLength(html) / 1024).toFixed(1)} KiB, ${demos.length} embedded demos)`
);
