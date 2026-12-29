# nsh-replay

[English](README.md) · **简体中文**

面向原生 [NSH](https://github.com/longbridge/nsh) 应用的结构化隐私优先会话回放工具（协议 v2.0），提供紧凑 `.nshrec.zst` 压缩归档与 100% 离线单文件 HTML 回放器。

当用户反馈「点了发送，界面没反应」时，`nsh-replay` 仅凭一份本地脱敏文件即可在离线浏览器中确定性还原现场——精确呈现最后一次可确认的点击、平滑虚拟光标与滑动拖尾、并发请求标记、可折叠 UI 节点树，并诚实区分 **引擎已提交**、**平台已应用**、**实际显示未知** 与 **证据缺失**。

## 真机原生窗口 vs 离线回放对照

基于真实 macOS AppKit 窗口（`nsh-platform-macos` + QuickJS TSX）实录，在零外网单文件 [`nsh-replay.html`](nsh-replay.html) 中 1:1 确定性回放：

| macOS 真机原生 NSH 窗口 | 100% 离线单文件回放效果 |
| :---: | :---: |
| ![macOS 真机原生 NSH 窗口](artifacts/06-real-macos-main.png) | ![离线回放 macOS 实录效果](artifacts/09-replay-real-main.png) |

| 可折叠 UI 节点树大纲与视口外筛选（浅色） | 平滑虚拟光标与滑动/滚动渐隐拖尾（深色） |
| :---: | :---: |
| ![可折叠节点树大纲与视口外筛选](artifacts/13-tree-outline-light.png) | ![平滑虚拟光标与滑动拖尾轨迹](artifacts/14-trails-dark.png) |

## 三步快速上手

需要稳定版 **Rust**（Edition 2024）与 **Node.js 22+**。

```sh
# 1. 驱动真实 nsh-core::Core 生成脱敏样例（同时输出 .nshrec.json 与 .nshrec.zst）
cargo run -p nsh-replay-demo

# 2. 直接双击或命令行打开零外网单文件回放器（支持导入 .nshrec.zst 与 .nshrec.json）
open nsh-replay.html

# 3. （可选，macOS）一键初始化隔离补丁并启动真实 macOS 原生 NSH Demo 窗口
./scripts/run-macos-demo.sh
```

将任意 `.nshrec.json` 一键转换为带完整性校验的 `.nshrec.zst`（`NSHR` 魔数 + 协议版本 + IEEE CRC32 + Zstd 负载）：

```sh
cargo run -p nsh-replay-demo -- --convert real-macos-demo.nshrec.json real-macos-demo.nshrec.zst
```

在 [`nsh-replay.html`](nsh-replay.html) 顶栏点击 **导出独立 HTML**，可将当前加载的脱敏会话打包为可独立双击离线播放的单文件 `.replay.html`，产物同样遵守零外网 CSP 且不泄露任何敏感数据。

## 性能基准（压缩、随机 Seek 与 5 分钟 Release 高压压测）

测试环境：**Apple M2 Max · macOS 26.6.2 · rustc 1.99.1 · Node.js v24.14.0**（`--release`，Zstd level 3）：

### Zstd 压缩与随机 Seek 实测

复现命令：`cargo run --release -p nsh-replay-demo` 与 `node --test web/tests/engine.test.mjs`：

| 会话样例 | 事件数 | Pretty JSON | Compact JSON | `.nshrec.zst` (JSON+Zstd) | 相对 Pretty 压缩比 | Rust 编码 / 解码 | 浏览器纯 JS 解压 | MsgPack+Zstd（对照） |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `demo`（无头 `nsh-core`） | 63 | 59,478 B | 28,416 B | **4,806 B** | **12.38×** (-91.9%) | 0.54 ms / 1.29 ms | ~2.6 ms | 4,629 B (12.85×) |
| `real-macos-demo`（真机 AppKit） | 40 | 221,757 B | 96,461 B | **8,855 B** | **25.04×** (-96.0%) | 0.53 ms / 2.30 ms | ~2.1 ms | 8,203 B (27.03×) |

- **为什么默认 JSON + Zstd**：体积已经达到 MessagePack + Zstd 的 ~96%，同时离线浏览器端直接复用零依赖原生 `JSON.parse`，仅内联 ~24 KiB 纯 JS RFC 8878 Zstd 解码器即可 0 外网瞬时解包。
- **随机 Seek 精度与耗时**：100 次确定性随机 Seek 与正向顺序回放 **100/100 完全一致**，基于检查点索引实测 **p50 = 0.015 ms**、**p95 = 0.027 ms**、**max = 0.157 ms**。

### 5 分钟 Release 高压性能压测

复现命令：`cargo run --release -p nsh-replay-demo --bin nsh-replay-bench`（内存口径：通过自定义 Rust `#[global_allocator]` 精确统计相对录制前基线的活跃堆增量与瞬时峰值）：

#### 1. 热路径单批录制耗时（`ObservingMountSink` 同步脱敏入队）

| 负载场景 | 样本规模 | p50 | p95 | p99 | max | 预算对照 |
| :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| 常规流式小批 | 2,000 批（5–7 items/批，均值 5.7） | **0.003 ms** (2.8 µs) | **0.004 ms** (4.4 µs) | **0.007 ms** (7.0 µs) | 0.023 ms (22.8 µs) | `p95 <= 0.500 ms`（**PASS**） |
| 500 节点一次性挂载 | 30 轮（500 创建节点 / 2,169 items/批） | **0.747 ms** | **1.524 ms** | — | 3.274 ms | 0 `gap` |

#### 2. 5 分钟持续高压会话模拟

模拟 **360 秒**逻辑时间（10 Hz 真实 `nsh-core` 流式回复提交 + 30 Hz 连续滚动 + 15 Hz 指针轨迹 + 周期点击/输入/业务标记/键盘视口切换 + 15 秒周期 Checkpoint），灌入默认 **5 分钟 / 16 MiB** 环形缓冲（`queue_capacity = 512`），最终稳态保留完整 **299.98 秒**滑动窗口：

| 指标维度 | `--release` 实测结果 | 说明 / 预算对照 |
| :--- | :--- | :--- |
| 会话完整性与淘汰 | 提交批次 **3,673** · 保留事件 **19,469** | 触发 Checkpoint 共 24 次（保留 20 / 环形淘汰 **4** 次），意外 `gap` = **0**，隐私金丝雀 0 泄漏 |
| 录制稳态常驻堆增量 | **12.41 MiB**（录制期峰值 12.48 MiB） | 精确 Rust 堆增量；预算 `<= 16.00 MiB`（**PASS**；经枚举装箱与 `VecDeque` 环形缓冲从 18.89 MiB 优化） |
| 导出瞬时峰值堆增量 | **12.58 MiB**（`finish()` + `.nshrec.zst` 编码） | 经零拷贝 `into_trace()` 与流式 CRC32/Zstd 从 51.09 MiB 优化 **-75.4%** |
| 5 分钟导出体积 | Compact JSON **9.80 MiB** (10,271,903 B) → `.nshrec.zst` **452.92 KiB** (463,788 B) | Zstd level 3 压缩比 **22.15×**（**-95.5%**） |
| 导出与解码校验耗时 | Compact JSON 17.93 ms · `.nshrec.zst` 编码 **23.80 ms** · 解码+校验 **109.95 ms** | `finish()` 校验和计算与装配：98.25 ms |

> **诚实边界说明**：以上压测为**离线合成高频负载**（由真实 `nsh_core::Core` + `ObservingMountSink` + `ManualClock` 在桌面端 Apple Silicon 上驱动），用于量化录制热路径开销、16 MiB 内存上限、环形缓冲淘汰与归档编解码吞吐，**不代表真机 iOS/macOS 渲染管线的端到端 FrameTime 或 GPU 合成耗时**。

## 隐私脱敏与三态证据原则

| 保障维度 | 协议 v2.0 约束 |
| :--- | :--- |
| **默认拒绝文本脱敏** | 严格遵循 `MaskSubtree > MaskText > SafeStatic` 继承优先级；原始文本在跨入写入线程前同步脱敏，仅精确命中白名单的静态界面标签可保留明文。 |
| **输入框零明文** | 原生 `Input` 仅采集 `{ len, composing, secure }`，绝不采集键入明文、草稿内容或 placeholder。 |
| **`MaskSubtree` 零细坐标泄漏** | 敏感子树内部所有子节点一律剥离；子树内的连续 `pointer` 轨迹点直接丢弃，离散点击坐标收敛到外层容器中心并标记 `masked: true`。 |
| **编译期静态业务标记** | 业务标记只允许静态枚举码表（`namespace + code + request?`），禁止写入任意自由文本或业务 JSON。 |
| **三态证据诚实报告** | 清晰区分 **引擎已提交**（`commit`）、**平台已应用**（`applied`）与 **实际显示未知**；有界队列背压溢出时立即写入 `gap` 并停止增量推断，绝不从损坏状态静默恢复。 |
| **100% 离线与导入安全** | 严格 CSP（`default-src 'none'; connect-src 'none'`），全量 `textContent` 防 XSS，导入时强制校验魔数、CRC32、长度上限、成环与截断。 |

## 宿主接入与极简 macOS 补丁

- **零侵入默认方案（`nsh-engine`）**：用 `ObservingMountSink<S>` 包装宿主 `MountSink` 即可捕获真实 `MountBatch`，无需改动 `nsh-core` / `nsh-engine` 一行代码（上游基线锁定 `longbridge/nsh` `6a83ed73f`，NSH `0.11.1`）。直接驱动 `Core` 的宿主可参考 [`patches/nsh-mount-observer.patch.md`](patches/nsh-mount-observer.patch.md)。
- **可选极简 macOS 观测补丁**：[`patches/nsh-macos-observer.patch`](patches/nsh-macos-observer.patch) 仅在 `nsh-platform-macos` 的 5 个文件中增加默认关闭、单次 relaxed atomic 守卫的 `PlatformObserver` trait，用于无感采集 `on_commit`、`on_applied`、`on_tap`、`on_pointer_move`、`on_pointer_scroll`、`on_scroll`、`on_viewport` 与预脱敏的 `on_input_state`。

## 已知边界

- v2.0 聚焦结构化 UI 几何、样式、绝对滚动位置、节流指针轨迹与脱敏文本，不录制原始像素、GPU Shader、WebView 内部 DOM 或视频画面（统一渲染为显式脱敏占位块）。
- 平台确认（`applied`）代表 UI 线程已应用 `MountBatch`，物理屏幕合成结果仍诚实标注为「显示未知」。
- 离线浏览器端解码默认支持 `JSON + Zstd` 容器（`encoding = 1`）；`MessagePack + Zstd`（`encoding = 2`）由 Rust crate 提供，用于体积与性能对比基准。

## 参与贡献

目录结构、完整测试命令、CI 一致性校验与 macOS 补丁维护流程请参阅 [`CONTRIBUTING.md`](CONTRIBUTING.md)。

## 开源协议

基于 [MIT License](LICENSE) 开源 — Copyright (c) 2026 GrinZero。
官方公开仓库：[https://github.com/GrinZero/nsh-replay](https://github.com/GrinZero/nsh-replay)。
