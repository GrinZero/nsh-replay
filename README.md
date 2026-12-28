# nsh-replay

NSH 原生结构化 Session Replay（协议 v2.0）完整可运行 MVP，面向客户端、QA 与 Agent 工程团队，用于回答：

> 当用户说「点了发送，界面没反应」时，能否用一份脱敏的本地文件，在离线浏览器中准确还原最后一次可确认的交互、并发业务标记与界面提交变化，并诚实区分「引擎已提交」「平台已应用」「实际显示未知」与「证据缺失」？

## 架构概览

- **上游锁定基线**：通过 Cargo git 依赖固定指向 `longbridge/nsh` `6a83ed73fcc82f3be54057e7eb786f47c81637b2`（NSH `0.11.1`，完整包含 `MountItem::FrameFrom`、`FrameContent`、`TreeOrder`、`Overflow`、`InputValue`、`ModalConfig` 等），克隆后可独立编译，不依赖本地旧版工作树。
- **零侵入挂载捕获**：`ObservingMountSink<S: MountSink>` 直接装饰 `nsh-engine` 的 `MountSink` 边界捕获真实 `MountBatch`，无需修改 `nsh-core` / `nsh-engine`。另在 [`patches/nsh-mount-observer.patch.md`](patches/nsh-mount-observer.patch.md) 提供面向直接驱动 `Core` 的宿主的最小只读 Observer 补丁设计说明。
- **隐私优先（跨线程前脱敏）**：严格遵循 `MaskSubtree > MaskText > SafeStatic` 优先级，默认全遮罩；`Input` 仅记录 `len + composing + secure`（零明文）；`MaskSubtree` 剥离所有内部子节点与精细点击坐标；业务标记仅允许编译期静态枚举码表（`namespace + code + request?`），禁止任意自由文本或业务 JSON。
- **系统鲁棒性**：单写入线程 + 有界队列非阻塞背压；滚动中间值 ≤ 30 Hz 合并且结束强制采集（绝不与 `ScrollBy` 二次累加）；结构丢包后立刻写入 `gap` 并停止应用后续增量（禁止从损坏镜像静默恢复）；周期性 `checkpoint` + 5 分钟 / 16 MiB 按检查点区间环形淘汰；临时文件 + `sync_all` + `rename` 原子导出 + 分段校验和截断检测；镜像与检查器历史按 `(surface, epoch, NodeId, createdSeq)` 区分生命周期以兼容 NSH 0.11+ `core/cull.rs` 裁剪重挂。
- **100% 离线 Web 回放器**：单文件 [`nsh-replay.html`](nsh-replay.html) 内置严格 CSP（`default-src 'none'; connect-src 'none'`）、零外部 CDN/网络请求、全量 `textContent` 防 XSS、黑白双主题、三态证据徽标、System Keyboard Inset 占位带、三轨时间轴与灰色证据缺口层。

## 目录结构

```text
nsh-replay/
├── Cargo.toml
├── crates/
│   ├── nsh-replay-protocol/   # v2.0 协议、静态码表、隐私策略、确定性镜像与导入校验
│   ├── nsh-replay-recorder/   # ObservingMountSink、单写入线程、背压/gap、checkpoint、原子导出
│   └── nsh-replay-demo/       # 真实 nsh-core::Core 驱动 Super-LOOI 聊天场景导出 demo.nshrec.json
├── patches/
│   └── nsh-mount-observer.patch.md
├── web/
│   ├── src/                   # engine.mjs / app.mjs / styles.css / template.html
│   ├── build.mjs              # 离线单文件构建器 -> nsh-replay.html
│   └── tests/                 # engine.test.mjs (Node) & browser.smoke.mjs (Playwright Chromium)
├── demo.nshrec.json           # 真实 NSH 引擎录制产物
├── nsh-replay.html            # 100% 离线单文件播放器
└── artifacts/                 # Chromium 真机验收截图
```

## 快速复现与验证

需要稳定版 Rust 与 Node.js 22+：

```sh
# 1. 运行全量 Rust 单元测试（A01 / A02 / A04 / A05 / A07 / 环形淘汰 / cull 重挂）
cargo test --workspace

# 2. 驱动真实 nsh-core::Core 生成 demo.nshrec.json 与无缺口对照会话
cargo run -p nsh-replay-demo

# 3. 构建 100% 离线单文件 Web 播放器 nsh-replay.html
node web/build.mjs

# 4. 运行 Node 自动化验收（A01 / A02 / A04 / A05 / A06 100次随机 Seek 基准）
node --test web/tests/engine.test.mjs

# 5. 运行 Chromium 真机交互、零外网请求与高清视觉截图验收
node web/tests/browser.smoke.mjs
```

直接用桌面浏览器打开 `nsh-replay.html` 即可完全离线播放内置样例或导入任意 `.nshrec.json` 文件。
