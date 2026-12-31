# nsh-replay

[English](README.md) · **简体中文**

面向原生 [NSH](https://github.com/longbridge/nsh) 应用的**零宿主 Patch**、隐私优先、多窗口结构化会话回放工具（**项目 `v0.0.3`**，使用二进制容器 **`format_version = 3`**），内置高压缩 `.nshrec.zst` 容器、L3 `nsh test --trace` 首层脱敏导入器与 100% 离线单文件 HTML 播放器。

`nsh-replay` `v0.0.3` **彻底移除对 `longbridge/nsh` 源码补丁与 `.nsh-vendor` 的依赖**（0 行上游改动）。当用户反馈「点了发送没反应」或「流式回复掉到键盘下面」时，直接把本地脱敏记录还原为确定性多窗口回放，直观呈现**透明遮罩吞点击双证诊断**、**显式安全区/键盘遮挡线**、**密码框零长度脱敏**以及诚实的数据来源与证据等级徽章（`TSX L1` / `Native Probe L2` / `Dev Trace L3` / 只读 `Legacy v2`）。

## 0-Patch 离线播放器实景预览

全部截图由真实无头 Chromium 离线打开 [`nsh-replay.html`](nsh-replay.html) 采集（强制 `default-src 'none'; connect-src 'none'`，0 外网请求）：

| 透明遮罩吞点击（L1+L2 双证）· 键盘安全区遮挡 · 密码零长度 | 多窗口 Surface 切换器（`Surface #2` 悬浮面板严格隔离） |
| :---: | :---: |
| ![透明遮罩吞点击与键盘遮挡](artifacts/v3-01-light-swallow-keyboard.png) | ![多窗口隔离 Surface #2](artifacts/v3-02-surface2-floating.png) |

| 滑动轨迹与 Native Probe Z 序（深色模式） | 折叠节点树与视口外过滤（浅色模式） |
| :---: | :---: |
| ![深色模式滚动轨迹与原生探针](artifacts/v3-03-dark-trails-scroll.png) | ![节点树与视口外过滤](artifacts/v3-04-tree-offscreen.png) |

## 三层零 Patch 跨端架构

1. **L1 跨平台 TSX SDK（`packages/nsh-replay`）+ 可选零 Patch `NodeRef` 桥（`crates/nsh-replay-nshm`）**：
   - `SurfaceObserverRootProps` 包装 `AppWindow`、`Popup`、`Modal` 根，固定输出 `testID="nsh-surface:<surfaceId>"`；**关闭态（`enabled === false`）不挂载 `onTouchStartCapture` prop（传 `undefined`）**，零跨桥派发。
   - 可选 6 行独立原生模块（`nsh-replay-nshm`）复用上游公开 FFI 类型 `nsh_core::element::NodeRef(pub NodeId)` 提供 `identify(view: NodeRef) -> u32`，将 `onTouchStartCapture` 的数字 `target` 精确映射为 `(surface_id, node_id, generation)`；无原生桥时自动优雅回退至纯 TSX 几何/闭包推断。
   - 组合安全的 `wrapScroll`、`wrapPress`、`wrapInput`（遇 `secure`/`masked`/`imeComposing` 在读取长度前直接短路，仅产出幂等 `{ redacted: true }`，绝不泄漏字符数与按键节奏），以及不重复扣减的 `computeEffectiveBottomInset(safe, keyboard) = Math.max(safe, keyboard)`。

2. **L2 可插拔按需只读原生探针（`crates/nsh-replay-recorder/src/probe`）**：
   - 非 UI 主线程阻塞、每 surface 最多 1 个在途请求、带超时预算、校验 `epoch` 防陈旧回包、采集线程原地脱敏后再入队；**严禁常驻监听**。
   - **默认 `NoopPlatformProbe`**：零平台依赖，Linux CI、macOS、Windows 开箱编译通过。
   - **macOS (`AppKitProbe`)**：主线程只读遍历本进程可见 `NSWindow`（按 `"nsh-surface:<id>"` 匹配内容根），flipped 逻辑 Points 转换，跳过 `NSSecureTextField` 与 `MaskSubtree` 内部。
   - **iOS (`UiKitProbe` 契约与几何算法)**：`V.convertRect(V.bounds, toView: R) - R.bounds.origin` 免疫键盘顶起偏移，合并 `Input` 外框与内层 `UITextField`/`UITextView`，遇 `isSecureTextEntry` 整框脱敏零长度读取。
   - **Windows (`windows-uia` 特性槽位)**：预留后台独立 `COINIT_MULTITHREADED` MTA 线程按需建 `IUIAutomation`、拍完立刻 `Drop`（确保闲置期 `UiaClientsAreListening()` 恒为 `false`）。完整 Windows 端交接规范见 [`docs/WINDOWS_ADAPTER_CONTRACT.md`](docs/WINDOWS_ADAPTER_CONTRACT.md)。

3. **L3 开发期与 CI `nsh test --trace` 流式脱敏导入器（`import-trace`）**：
   - 严格解析 `nsh test --trace` 真实文本格式（`── <step>: <N> items` + 3 空格缩进），在解析首层即剥离步骤参数、`Text` 原文与长度、`InputValue` 明文与编辑计数 `count`，输出标注 `source = trace_model_l3` / `evidence = trace_model` 的 `.nshr`（`format_version = 3`）文件。

## 快速开始

依赖稳定版 **Rust**（Edition 2024）与 **Node.js 22+**，无需拉取或修改 `longbridge/nsh`：

```sh
# 1. 运行 Rust 工作区静态检查与全量单测
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 2. 运行 L1 TSX SDK 与离线播放器引擎单测
node --test packages/nsh-replay/tests/*.test.mjs
node --test web/tests/engine.test.mjs

# 3. 生成多窗口诊断样本与 L3 trace 脱敏样本（format_version = 3）
cargo run -p nsh-replay-demo

# 4. 从 `nsh test --trace` 文本流首层脱敏导入为 format_version = 3 归档
cargo run -p nsh-replay-demo -- import-trace --target ios --nsh-rev 0.11.1 --input trace.txt --output failure.nshrec.zst

# 5. 双击或命令打开 100% 离线单文件播放器（原生支持 format_version = 3、legacy v2 只读兼容与本地 .trace 文本导入）
open nsh-replay.html
```

零补丁 TSX 业务接入示例见 [`examples/zero-patch-chat/`](examples/zero-patch-chat/)。

## 诚实的隐私边界与五大根治保证

> **版本说明**：项目 `nsh-replay` `v0.0.3` 使用二进制容器 `format_version = 3`（`.nshr` / `.nshrec.zst`，兼容只读升级 legacy `format_version = 2`）。

| 维度 | 项目 `v0.0.3`（`format_version = 3`）保证 |
| :--- | :--- |
| **诚实界定隐私边界** | **生产态 SDK（L1/L2）**在采集入口即做结构化脱敏（内存环与导出文件不含用户明文或任意自由字符串）；**开发态 L3（`import-trace`）**输入端 stdout 含明文，由导入器在解析首层剥离后输出脱敏 `format_version = 3` 文件。 |
| **密码零长度泄漏** | `char_len: Option<u32>` 默认 `None`（序列化省略，**绝不用 `0` 代替**）；凡 `secure`/`masked`/`ime_composing`/`MaskSubtree` 在读长度前直接拦截，仅产出幂等 `{ redacted: true }` 并抑制逐键节奏，经 1 字节 vs 64 字节差分单测验证输出字节 100% 一致。 |
| **多窗口一等公民 `surface_id`** | 节点注册、布局、触摸、滚动、Insets、原生快照、空间隐私索引与 `Keyframe` 全部按 `(surface_id, epoch, node_id, generation)` 分区隔离，校验器拒绝跨 surface 串树。 |
| **运行期动态启停与首帧 Keyframe** | 摆脱启动期一次性 `needs_tree_order`；随时调用 `start_capture()` 递增 `epoch` 并从存活注册表立即合成自足首帧 `Keyframe`，配合有界环形缓冲区按整段淘汰旧段。 |
| **诚实证据等级** | 生产态 `format_version = 3` 不再伪造不可得的引擎 `MountBatch` commit→apply 延迟；逐事件明确标注来源（`tsx_l1` / `native_probe_l2` / `trace_model_l3` / `legacy_v2`）与证据级别。 |

## 诚实的三态 A / B / C 基准测试

在 **Apple Silicon macOS · Rust Edition 2024 `--release`** 下通过 `cargo run --release -p nsh-replay-demo --bin nsh-replay-bench` 实测（每组 10 轮 × 1,000 ticks = 10,000 ticks，内存由自定义 Rust `#[global_allocator]` 精确统计相对基线增量）：

### 1. 同负载 A / B / C 对比

| 分组 | p50 (µs) | p95 (µs) | p99 (µs) | 均值 (µs) | 相对 A 组差值 (p50 / p95 / 均值) | 堆增量 (KiB) |
| :--- | ---: | ---: | ---: | ---: | :--- | ---: |
| **A · 无 SDK 基线** | 0.042 | 0.084 | 0.125 | 0.062 | 基线 | 78.1 |
| **B1 · 接入关闭态 (Dormant)** | 0.084 | 0.125 | 0.166 | 0.113 | `+0.042 / +0.041 / +0.051 µs` | 87.3 |
| **B2 · 接入关闭态 (RegistryReady)** | 0.208 | 0.250 | 0.292 | 0.203 | `+0.166 / +0.166 / +0.141 µs` | 78.1 |
| **C1 · 录制开启态 (L1)** | 0.334 | 0.625 | 0.875 | 0.383 | `+0.292 / +0.541 / +0.320 µs` | 6,275.2 |
| **C2 · 录制开启态 (L1+L2 探针)** | 0.209 | 0.458 | 0.708 | 0.275 | `+0.167 / +0.374 / +0.213 µs` | 6,345.1 |

### 2. 连续 5 分钟 Flight Recorder 压力环与容器编解码（C3 组）

模拟 **360 s** 逻辑时间持续写入默认 **5 分钟 / 16 MiB** 环形缓冲区（`queue_capacity = 512`），保留 **299.90 s** 完整滑动窗口：

| 指标 | `--release` 实测值 | 预算 / 说明 |
| :--- | :--- | :--- |
| 保留事件 / 淘汰 / 缺口 | **9,029** 事件 · **5** 次整段 Keyframe 淘汰 · **0** 缺口 | 299.90 s 滑动窗口，0 隐私泄漏 |
| 稳态 / 录制峰值 / 导出峰值堆增量 | **6.74 MiB** 稳态 · **6.77 MiB** 峰值 · **6.82 MiB** 导出峰值 | 预算 `<= 16.00 MiB`（**PASS**） |
| 归档体积压缩（Zstd L3） | Compact JSON **2,432.79 KiB** → `.nshrec.zst` **87.57 KiB** | **27.78×** 压缩比（`-96.4%`） |
| 导出与解码耗时 | `finish()` 15.53 ms · Zstd 编码 **4.80 ms** · 解码校验 **18.56 ms** | 双窗口 100× 随机 Seek：p50 **0.015 ms**、p95 **0.050 ms** |

> **诚实边界说明**：以上数字来自桌面 Apple Silicon 上确定性合成负载对 Rust 录制器热路径、待命注册表、空间隐私索引、环形淘汰与容器编解码的精确计量；各端真机渲染 `FrameTime` 与 `AppKit`/`UIKit`/`Windows MTA UIA` 探针耗时需在目标真机使用平台原生帧分析工具单独计量。

## 贡献指南与开源协议

- 仓库结构、测试与 Windows 适配器交接规范：[`CONTRIBUTING.md`](CONTRIBUTING.md) 与 [`docs/WINDOWS_ADAPTER_CONTRACT.md`](docs/WINDOWS_ADAPTER_CONTRACT.md)。
- 基于 [MIT License](LICENSE) 开源 — Copyright (c) 2026 GrinZero。
