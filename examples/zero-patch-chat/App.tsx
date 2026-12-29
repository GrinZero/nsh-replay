import { mount, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Input } from "nsh/base";
import {
  createReplayClient,
  SurfaceObserverRootProps,
  computeEffectiveBottomInset,
} from "../../packages/nsh-replay/index.mjs";

// Optional zero-patch native bridge (`nsh-replay-nshm`):
// When registered inside an NSH host app via `#[native_module("nsh-replay/native")]`,
// `nativeBridge.identify(ref.node ?? ref)` returns the exact numeric `NodeId: u32`.
// When absent, `packages/nsh-replay` gracefully degrades to pure-TSX geometry heuristics.
const optionalNativeBridge = (globalThis as any).__NSH_REPLAY_NATIVE_BRIDGE__ ?? null;

const replay = createReplayClient({
  enabled: false, // Starts OFF -> SurfaceObserverRoot mounts NO onTouchStartCapture prop!
  nativeBridge: optionalNativeBridge,
});

function ZeroPatchChatApp() {
  const recording = signal(false);
  const draft = signal("");
  const password = signal("");
  const showOverlayBug = signal(false);

  const toggleRecording = () => {
    if (recording()) {
      replay.stop();
      recording.set(false);
    } else {
      replay.start(); // Increments epoch & synthesizes immediate self-contained Keyframe!
      recording.set(true);
    }
  };

  // Multi-surface root props (`testID="nsh-surface:1"`, zero touch capture when OFF)
  const rootProps = () => SurfaceObserverRootProps(replay, 1, { kind: "main_window", labelCode: "main_chat" });

  // Exact NodeRef targets (or graceful pure-TSX fallback)
  const scrollTarget = replay.useReplayTarget(1, { roleCode: "scroll_list", testId: "chat-scroll", viewKind: "scroll" });
  const sendTarget = replay.useReplayTarget(1, { roleCode: "button", testId: "send-btn", viewKind: "button" });
  const overlayTarget = replay.useReplayTarget(1, { roleCode: "overlay", testId: "transparent-overlay", viewKind: "overlay" });
  const pwdTarget = replay.useReplayTarget(1, { roleCode: "password_input", testId: "password-input", viewKind: "input" });

  const handleSend = replay.wrapPress(1, sendTarget.getNodeRef, () => {
    draft.set("");
  });

  const handleScroll = replay.wrapScroll(1, scrollTarget.getNodeRef, () => {});

  // Password field: wrapInput short-circuits BEFORE reading value.length -> zero length leakage!
  const handlePasswordChange = replay.wrapInput(
    1,
    pwdTarget.getNodeRef,
    { secure: true, masked: true, testId: "password-input" },
    ({ value }: { value: string }) => password.set(value),
  );

  // Example effective bottom inset calculation (never double-adds safeArea + keyboard!)
  const _effectiveBottom = computeEffectiveBottomInset(34, 302);

  return (
    <View {...rootProps()} style={{ flex: 1, backgroundColor: "#0B0E14" }}>
      <View style={{ padding: 16, flexDirection: "row", justifyContent: "space-between" }}>
        <Text testID="nsh-replay:safe-static" style={{ color: "#F8FAFC", fontWeight: "700" }}>
          Super-LOOI · 0-Patch Replay
        </Text>
        <View role="button" onPress={toggleRecording}>
          <Text testID="nsh-replay:safe-static" style={{ color: "#60A5FA" }}>
            {recording() ? "Stop Replay" : "Start Replay"}
          </Text>
        </View>
      </View>

      <Scroll ref={scrollTarget.ref} onLayout={scrollTarget.onLayout} onScroll={handleScroll} style={{ flex: 1 }}>
        <View style={{ padding: 16, gap: 12 }}>
          <View testID="nsh-replay:mask-subtree" style={{ padding: 12, backgroundColor: "#2A1F10", borderRadius: 10 }}>
            <Text style={{ color: "#FDE68A" }}>Private Vault (interior stripped)</Text>
          </View>
          <Input
            ref={pwdTarget.ref}
            testID="password-input"
            masked={true}
            value={password()}
            onChange={handlePasswordChange}
            placeholder="Password (zero length leaked)"
          />
        </View>
      </Scroll>

      <View style={{ padding: 14, flexDirection: "row", gap: 8 }}>
        <Input value={draft()} onChange={({ value }: { value: string }) => draft.set(value)} style={{ flex: 1 }} />
        <View ref={sendTarget.ref} onLayout={sendTarget.onLayout} testID="send-btn" role="button" onPress={handleSend}>
          <Text testID="nsh-replay:safe-static" style={{ color: "#FFFFFF" }}>
            Send
          </Text>
        </View>
      </View>

      {showOverlayBug() ? (
        <View
          ref={overlayTarget.ref}
          onLayout={overlayTarget.onLayout}
          testID="transparent-overlay"
          style={{ position: "absolute", right: 0, bottom: 0, width: 130, height: 100 }}
        />
      ) : null}
    </View>
  );
}

mount(() => (
  <Window id="main" title="Zero-Patch NSH Replay Demo">
    {ZeroPatchChatApp}
  </Window>
));
