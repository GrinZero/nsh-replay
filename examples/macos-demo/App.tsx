import { mount, Scroll, signal, Text, View, host } from "nsh";
import { Window } from "nsh/desktop";
import { Dialog, Input } from "nsh/base";

type MessageRole = "user" | "agent1" | "agent2";

interface ChatMessage {
  id: number;
  role: MessageRole;
  author: string;
  body: string;
  status: string;
}

const INITIAL_MESSAGES: ChatMessage[] = [
  {
    id: 1,
    role: "agent1",
    author: "Agent #1",
    body: "会话已建立。当前窗口运行在真实 nsh-platform-macos + QuickJS TSX 上，所有提交批次与原生交互均在跨线程前完成脱敏。",
    status: "Done",
  },
  {
    id: 2,
    role: "user",
    author: "User",
    body: "请帮我排查刚才点击发送后消息区没有自动滚动到底部的原因，并核对隐私卡片是否被完整遮罩。",
    status: "Done",
  },
  {
    id: 3,
    role: "agent1",
    author: "Agent #1",
    body: "已收到诊断请求。我先检查挂载批次顺序与 Scroll 节点的绝对偏移上报，确保不会与 ScrollBy 发生二次累加。",
    status: "Done",
  },
  {
    id: 4,
    role: "agent2",
    author: "Agent #2",
    body: "并发校验已同步启动：正在核查 MaskSubtree 容器剥离、原生 Input 零明文状态以及主线程 apply 确认闭环。",
    status: "Done",
  },
  {
    id: 5,
    role: "agent1",
    author: "Agent #1",
    body: "你可以直接在下方输入框键入任意测试文本并点击发送，随后上下滚动此消息列表、开关隐私浮层或点击标记问题，最后一键导出 .nshrec.json。",
    status: "Done",
  },
];

function App() {
  const recording = signal(true);
  const modalOpen = signal(false);
  const draft = signal("");
  const messages = signal<ChatMessage[]>(INITIAL_MESSAGES);
  const statusHint = signal("录制中 · 点击顶部导出即可保存 .nshrec.json");
  const nextMsgId = signal(100);
  const nextReqId = signal(1);

  const emitMark = (namespace: string, code: string, request?: number) => {
    if (!host.available()) return;
    host.post("replay.mark", request != null ? { namespace, code, request } : { namespace, code });
  };

  const toggleRecording = () => {
    const next = !recording();
    recording.set(next);
    if (!host.available()) return;
    host.call("replay.toggle", { active: next }).then(
      (res: any) => {
        const active = Boolean(res?.active);
        recording.set(active);
        statusHint.set(active ? "录制已恢复 · 实时采集原生提交与交互" : "录制已暂停 · 不再写入新事件");
      },
      () => {},
    );
  };

  const handleBookmark = () => {
    emitMark("qa", "bookmark");
    statusHint.set("已插入问题标记 (Bookmark)");
  };

  const handleToggleModal = () => {
    modalOpen.set(!modalOpen());
  };

  const handleExport = (openPlayer: boolean) => {
    if (!host.available()) return;
    statusHint.set("正在原子导出回放文件...");
    host.call("replay.export", { openPlayer }).then(
      (res: any) => {
        if (res?.ok) {
          statusHint.set(`已导出 (${res.events} 事件 · ${res.committed}/${res.applied} 批)`);
        } else {
          statusHint.set("导出失败");
        }
      },
      () => statusHint.set("导出失败"),
    );
  };

  const handleOpenPlayer = () => {
    if (!host.available()) return;
    host.post("replay.open_player", {});
    statusHint.set("已打开离线回放器 nsh-replay.html");
  };

  const updateMessage = (id: number, patch: Partial<ChatMessage>) => {
    messages.update((list) =>
      list.map((m) => (m.id === id ? { ...m, ...patch } : m)),
    );
  };

  const handleSend = () => {
    const content = draft().trim();
    if (!content) return;
    draft.set("");

    const userMsgId = nextMsgId();
    const a1MsgId = userMsgId + 1;
    const a2MsgId = userMsgId + 2;
    nextMsgId.set(userMsgId + 3);

    const req1 = nextReqId();
    const req2 = req1 + 1;
    nextReqId.set(req1 + 2);

    // Emit user send mark
    emitMark("chat", "send", req1);

    messages.update((list) => [
      ...list,
      {
        id: userMsgId,
        role: "user",
        author: "User",
        body: content,
        status: "Done",
      },
    ]);

    // Concurrent stream #1 (Agent #1)
    setTimeout(() => {
      emitMark("agent", "request_start", req1);
      messages.update((list) => [
        ...list,
        {
          id: a1MsgId,
          role: "agent1",
          author: "Agent #1",
          body: "正在分析本轮发送事件与主线程挂载时序...",
          status: "Thinking...",
        },
      ]);
    }, 90);

    setTimeout(() => {
      emitMark("agent", "first_output", req1);
      updateMessage(a1MsgId, {
        body: "首包已输出：commit 批次已从引擎线程投递至 AppKit 主队列，正在校验 Scroll 偏移与可见区裁剪。",
        status: "Streaming...",
      });
    }, 280);

    setTimeout(() => {
      updateMessage(a1MsgId, {
        body: "诊断完成：Engine Commit 与 AppKit Apply 已 1:1 闭环确认，原生输入内容在跨线程前已脱敏为字符长度。",
        status: "Done",
      });
      emitMark("agent", "finish", req1);
    }, 640);

    // Concurrent stream #2 (Agent #2) overlapping with stream #1
    setTimeout(() => {
      emitMark("agent", "request_start", req2);
      messages.update((list) => [
        ...list,
        {
          id: a2MsgId,
          role: "agent2",
          author: "Agent #2",
          body: "并行安全审计已启动，正在扫描 MaskSubtree 隐私边界...",
          status: "Thinking...",
        },
      ]);
    }, 170);

    setTimeout(() => {
      emitMark("agent", "first_output", req2);
      updateMessage(a2MsgId, {
        body: "首包已输出：确认敏感卡片内部节点与精细点击坐标均已剥离，仅保留外部容器占位框。",
        status: "Streaming...",
      });
    }, 420);

    setTimeout(() => {
      updateMessage(a2MsgId, {
        body: "审计通过：双路并发流式回复完成，可点击「标记问题」或「导出回放」检验三轨时间轴。",
        status: "Done",
      });
      emitMark("agent", "finish", req2);
    }, 820);
  };

  return (
    <View style={{ flex: 1, backgroundColor: "#F6F7F9" }}>
      {/* Top Control Bar */}
      <View
        style={{
          backgroundColor: "#FFFFFF",
          paddingHorizontal: 16,
          paddingVertical: 12,
          borderBottomWidth: 1,
          borderBottomColor: "#E4E7EC",
          gap: 10,
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <Text
              testID="nsh-replay:safe-static"
              style={{ fontSize: 16, fontWeight: "700", color: "#111827" }}
            >
              Super-LOOI
            </Text>
            <View
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 5,
                backgroundColor: recording() ? "#FEF2F2" : "#F3F4F6",
                borderWidth: 1,
                borderColor: recording() ? "#FECACA" : "#D1D5DB",
                borderRadius: 999,
                paddingHorizontal: 8,
                paddingVertical: 2,
              }}
            >
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: recording() ? "#DC2626" : "#6B7280",
                }}
              />
              <Text
                testID="nsh-replay:safe-static"
                style={{
                  fontSize: 11,
                  fontWeight: "600",
                  color: recording() ? "#B91C1C" : "#4B5563",
                }}
              >
                {recording() ? "REC" : "PAUSED"}
              </Text>
            </View>
          </View>

          <Text
            testID="nsh-replay:safe-static"
            style={{ fontSize: 11, color: "#6B7280" }}
          >
            macOS Native NSH
          </Text>
        </View>

        <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
          <View
            testID="btn-toggle-rec"
            role="button"
            onPress={toggleRecording}
            style={{
              backgroundColor: recording() ? "#111827" : "#2563EB",
              borderRadius: 7,
              paddingHorizontal: 10,
              paddingVertical: 6,
            }}
          >
            <Text
              testID="nsh-replay:safe-static"
              style={{ fontSize: 12, fontWeight: "600", color: "#FFFFFF" }}
            >
              {recording() ? "停止录制" : "开始录制"}
            </Text>
          </View>

          <View
            testID="btn-bookmark"
            role="button"
            onPress={handleBookmark}
            style={{
              backgroundColor: "#FFF7ED",
              borderWidth: 1,
              borderColor: "#FED7AA",
              borderRadius: 7,
              paddingHorizontal: 10,
              paddingVertical: 6,
            }}
          >
            <Text
              testID="nsh-replay:safe-static"
              style={{ fontSize: 12, fontWeight: "600", color: "#C2410C" }}
            >
              标记问题
            </Text>
          </View>

          <View
            testID="btn-modal"
            role="button"
            onPress={handleToggleModal}
            style={{
              backgroundColor: "#FFFFFF",
              borderWidth: 1,
              borderColor: "#D0D5DD",
              borderRadius: 7,
              paddingHorizontal: 10,
              paddingVertical: 6,
            }}
          >
            <Text
              testID="nsh-replay:safe-static"
              style={{ fontSize: 12, fontWeight: "500", color: "#344054" }}
            >
              隐私浮层
            </Text>
          </View>

          <View style={{ flex: 1 }} />

          <View
            testID="btn-export"
            role="button"
            onPress={() => handleExport(false)}
            style={{
              backgroundColor: "#2563EB",
              borderRadius: 7,
              paddingHorizontal: 11,
              paddingVertical: 6,
            }}
          >
            <Text
              testID="nsh-replay:safe-static"
              style={{ fontSize: 12, fontWeight: "600", color: "#FFFFFF" }}
            >
              导出回放
            </Text>
          </View>

          <View
            testID="btn-open-player"
            role="button"
            onPress={handleOpenPlayer}
            style={{
              backgroundColor: "#FFFFFF",
              borderWidth: 1,
              borderColor: "#D0D5DD",
              borderRadius: 7,
              paddingHorizontal: 10,
              paddingVertical: 6,
            }}
          >
            <Text
              testID="nsh-replay:safe-static"
              style={{ fontSize: 12, fontWeight: "500", color: "#344054" }}
            >
              回放器
            </Text>
          </View>
        </View>
      </View>

      {/* Scrollable Chat Timeline */}
      <Scroll
        testID="chat-scroll"
        style={{ flex: 1, backgroundColor: "#F6F7F9" }}
      >
        <View style={{ padding: 16, gap: 12 }}>
          {/* Explicit MaskSubtree Sensitive Card (Canary Secret Inside) */}
          <View
            testID="nsh-replay:mask-subtree"
            style={{
              backgroundColor: "#FFFBEB",
              borderWidth: 1,
              borderColor: "#FCD34D",
              borderRadius: 12,
              padding: 14,
              gap: 6,
            }}
          >
            <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
              <Text style={{ fontSize: 12, fontWeight: "700", color: "#92400E" }}>
                Private Vault · MaskSubtree
              </Text>
              <Text style={{ fontSize: 11, fontWeight: "600", color: "#B45309" }}>
                SENSITIVE
              </Text>
            </View>
            <Text style={{ fontSize: 13, color: "#78350F" }}>
              API Key: CANARY-VAULT-SECRET-9F2A-771C
            </Text>
            <Text style={{ fontSize: 12, color: "#92400E" }}>
              Token: sk-live-canary-vault-884120 · 此卡片内部在回放中必须完全剥离
            </Text>
          </View>

          {/* Messages */}
          <Each of={messages()}>
            {(msg) => {
              const isUser = () => msg().role === "user";
              const isAgent2 = () => msg().role === "agent2";
              return (
                <View
                  style={{
                    alignItems: isUser() ? "flex-end" : "flex-start",
                  }}
                >
                  <View
                    style={{
                      width: "86%",
                      backgroundColor: isUser()
                        ? "#111827"
                        : isAgent2()
                          ? "#EFF6FF"
                          : "#FFFFFF",
                      borderWidth: 1,
                      borderColor: isUser()
                        ? "#111827"
                        : isAgent2()
                          ? "#BFDBFE"
                          : "#E4E7EC",
                      borderRadius: 12,
                      paddingHorizontal: 14,
                      paddingVertical: 11,
                      gap: 6,
                    }}
                  >
                    <View
                      style={{
                        flexDirection: "row",
                        alignItems: "center",
                        justifyContent: "space-between",
                      }}
                    >
                      <Text
                        testID="nsh-replay:safe-static"
                        style={{
                          fontSize: 11,
                          fontWeight: "600",
                          color: isUser()
                            ? "#D1D5DB"
                            : isAgent2()
                              ? "#1D4ED8"
                              : "#4B5563",
                        }}
                      >
                        {msg().author}
                      </Text>
                      <Text
                        testID="nsh-replay:safe-static"
                        style={{
                          fontSize: 11,
                          color: isUser() ? "#9CA3AF" : "#6B7280",
                        }}
                      >
                        {msg().status}
                      </Text>
                    </View>
                    <Text
                      style={{
                        fontSize: 13,
                        lineHeight: 19,
                        color: isUser() ? "#FFFFFF" : "#1F2937",
                      }}
                    >
                      {msg().body}
                    </Text>
                  </View>
                </View>
              );
            }}
          </Each>
        </View>
      </Scroll>

      {/* Bottom Status Strip + Native Input Composer */}
      <View
        style={{
          backgroundColor: "#FFFFFF",
          borderTopWidth: 1,
          borderTopColor: "#E4E7EC",
          paddingHorizontal: 16,
          paddingTop: 10,
          paddingBottom: 14,
          gap: 8,
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
          <Input
            testID="chat-input"
            value={draft()}
            onChange={({ value }) => draft.set(value)}
            onSubmit={handleSend}
            placeholder="输入消息..."
            style={{
              flex: 1,
              height: 36,
              paddingHorizontal: 12,
              borderRadius: 9,
              borderWidth: 1,
              borderColor: "#D0D5DD",
              backgroundColor: "#F9FAFB",
              fontSize: 13,
              color: "#111827",
            }}
          />
          <View
            testID="btn-send"
            role="button"
            onPress={handleSend}
            style={{
              backgroundColor: "#111827",
              borderRadius: 9,
              height: 36,
              paddingHorizontal: 16,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <Text
              testID="nsh-replay:safe-static"
              style={{ fontSize: 13, fontWeight: "600", color: "#FFFFFF" }}
            >
              发送
            </Text>
          </View>
        </View>

        <Text
          testID="status-hint"
          style={{ fontSize: 11, color: "#6B7280" }}
        >
          {statusHint()}
        </Text>
      </View>

      {/* Real Native Modal / Dialog Overlay */}
      <Dialog
        open={modalOpen()}
        presentation="formSheet"
        animation="fade"
        accessibilityLabel="隐私录制说明"
        onOpenChange={({ open }) => modalOpen.set(open)}
        style={{
          flex: 1,
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: "rgba(15, 23, 42, 0.36)",
        }}
      >
        <View
          style={{
            backgroundColor: "#FFFFFF",
            borderRadius: 14,
            borderWidth: 1,
            borderColor: "#E4E7EC",
            padding: 20,
            gap: 12,
            width: 360,
          }}
        >
          <Text
            testID="nsh-replay:safe-static"
            style={{ fontSize: 16, fontWeight: "700", color: "#111827" }}
          >
            隐私保护与录制边界
          </Text>
          <Text
            testID="nsh-replay:safe-static"
            style={{ fontSize: 13, lineHeight: 19, color: "#4B5563" }}
          >
            默认遵循 MaskSubtree &gt; MaskText &gt; SafeStatic 白名单脱敏策略。
          </Text>
          <Text
            testID="nsh-replay:safe-static"
            style={{ fontSize: 12, lineHeight: 18, color: "#6B7280" }}
          >
            原生 Input 仅采集字符长度与 IME 状态；敏感卡片在跨线程前已剥离全部子节点。
          </Text>
          <View style={{ flexDirection: "row", justifyContent: "flex-end", paddingTop: 4 }}>
            <View
              testID="btn-close-modal"
              role="button"
              onPress={() => modalOpen.set(false)}
              style={{
                backgroundColor: "#111827",
                borderRadius: 8,
                paddingHorizontal: 14,
                paddingVertical: 7,
              }}
            >
              <Text
                testID="nsh-replay:safe-static"
                style={{ fontSize: 12, fontWeight: "600", color: "#FFFFFF" }}
              >
                关闭浮层
              </Text>
            </View>
          </View>
        </View>
      </Dialog>
    </View>
  );
}

mount(() => <Window id="main" title="Super-LOOI · NSH Replay macOS Demo">{App}</Window>);
