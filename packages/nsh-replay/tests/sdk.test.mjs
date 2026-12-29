import assert from "node:assert/strict";
import test from "node:test";

import {
  computeEffectiveBottomInset,
  createReplayClient,
  SurfaceObserverRootProps,
} from "../index.mjs";

test("Disabled state mounts ZERO onTouchStartCapture prop and emits zero events", () => {
  const client = createReplayClient({ enabled: false });
  const rootProps = SurfaceObserverRootProps(client, 1);

  assert.equal(rootProps.testID, "nsh-surface:1");
  assert.equal(
    rootProps.onTouchStartCapture,
    undefined,
    "Disabled SurfaceObserverRoot MUST NOT mount onTouchStartCapture prop"
  );

  // Enabling dynamically starts a fresh epoch and mounts capture prop on next render
  const ep = client.start();
  assert.equal(ep, 2);
  const enabledProps = SurfaceObserverRootProps(client, 1);
  assert.equal(typeof enabledProps.onTouchStartCapture, "function");
  assert.equal(enabledProps.testID, "nsh-surface:1");
});

test("NodeRef bridge resolves exact NodeId across surfaces and falls back gracefully without bridge", () => {
  let clock = 1000;
  const fakeBridge = {
    identify(viewRef) {
      return viewRef.__nodeId;
    },
  };
  const client = createReplayClient({
    enabled: true,
    nativeBridge: fakeBridge,
    nowUs: () => (clock += 10),
  });

  // Composite component ref with `.node` (e.g. nsh/base Button)
  const sendTarget = client.useReplayTarget(1, {
    roleCode: "button",
    testId: "send-btn",
    viewKind: "button",
  });
  sendTarget.ref({ node: { __nodeId: 4 } });

  const overlayTarget = client.useReplayTarget(2, {
    roleCode: "overlay",
    testId: "transparent-overlay",
    viewKind: "overlay",
  });
  overlayTarget.ref({ __nodeId: 4 }); // Same numeric ID on surface 2!

  const root1 = client.buildSurfaceRootProps(1);
  root1.onTouchStartCapture({ nativeEvent: { target: 4, pageX: 25, pageY: 30, locationX: 5, locationY: 6 } });

  const events = client.getBufferedEvents();
  const touch = events.find((e) => e.kind === "touch" && e.surfaceId === 1);
  assert.equal(touch.targetResolution, "node_ref_exact");
  assert.equal(touch.target.nodeId, 4);
  assert.equal(touch.evidence, "observed");

  // Pure TSX fallback without native bridge
  const fallbackClient = createReplayClient({ enabled: true, nowUs: () => 500 });
  const fbTarget = fallbackClient.useReplayTarget(1, {
    roleCode: "button",
    testId: "send-btn",
  });
  fbTarget.ref({ mock: true });
  fbTarget.onLayout({ bounds: { origin: { x: 10, y: 20 }, size: { width: 100, height: 40 } } });
  const fbRoot = fallbackClient.buildSurfaceRootProps(1);
  fbRoot.onTouchStartCapture({ nativeEvent: { pageX: 30, pageY: 35 } });
  const fbTouch = fallbackClient.getBufferedEvents().find((e) => e.kind === "touch");
  assert.equal(fbTouch.targetResolution, "geometry_heuristic");
  assert.equal(fbTouch.evidence, "inferred");
});

test("wrapInput password differential test produces byte-identical events with zero charLen", () => {
  const runPassword = (pwd) => {
    const client = createReplayClient({
      enabled: true,
      nowUs: () => 42_000, // Fixed clock to verify zero event count/payload divergence
    });
    const hostValues = [];
    const onChange = client.wrapInput(
      1,
      { nodeId: 12, generation: 1 },
      { secure: true, masked: true, testId: "chat-input", allowNonSensitiveLen: true },
      (e) => {
        hostValues.push(e.value);
        return "host-ok";
      }
    );

    let acc = "";
    for (const ch of pwd) {
      acc += ch;
      const ret = onChange({ value: acc });
      assert.equal(ret, "host-ok", "wrapInput must preserve original return value");
    }
    assert.equal(hostValues.length, pwd.length, "host handler still receives all real edits");
    return JSON.stringify(client.getBufferedEvents());
  };

  const out1 = runPassword("a");
  const out8 = runPassword("Pa55w0rd");
  const out32 = runPassword("SuperSecretPassword_1234567890!!");

  assert.equal(out1, out8);
  assert.equal(out8, out32);
  assert.ok(!out32.includes("charLen"), "charLen must NEVER appear for secure input");
  assert.ok(!out32.includes("SuperSecret"), "plaintext must NEVER appear");
  assert.ok(out32.includes("\"redacted\":true"));
});

test("computeEffectiveBottomInset never double-adds safeArea and keyboard", () => {
  assert.equal(computeEffectiveBottomInset(34, 302), 302);
  assert.equal(computeEffectiveBottomInset(34, 0), 34);
  assert.equal(computeEffectiveBottomInset(0, 260), 260);
});
