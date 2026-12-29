export const PROTOCOL_VERSION: "3.0";

export type PrivacyLevel = "safe_static" | "mask_text" | "mask_subtree";

export interface NativeReplayBridge {
  /** Zero-patch public FFI wrapping `nsh_core::element::NodeRef(pub NodeId) -> u32`. */
  identify(viewRef: unknown): number;
}

export interface ReplayClientOptions {
  enabled?: boolean;
  nativeBridge?: NativeReplayBridge | null;
  sink?: ((event: Record<string, unknown>) => void) | null;
  nowUs?: () => number;
  maxBufferedEvents?: number;
  allowlistTestIds?: Set<string> | null;
}

export interface NodeRefToken {
  nodeId: number;
  generation: number;
}

export function computeEffectiveBottomInset(safeAreaBottom?: number, keyboardOverlap?: number): number;
export function resolvePrivacyLevel(marker?: string | null, fallback?: PrivacyLevel): PrivacyLevel;
export function createReplayClient(options?: ReplayClientOptions): {
  isEnabled(): boolean;
  getEpoch(): number;
  start(): number;
  stop(): void;
  buildSurfaceRootProps(
    surfaceId: number,
    opts?: {
      kind?: string;
      labelCode?: string;
      w?: number;
      h?: number;
      scaleFactor?: number;
      onTouchStartCapture?: (event: unknown) => unknown;
      onLayout?: (event: unknown) => unknown;
    }
  ): {
    testID: string;
    onTouchStartCapture: ((event: unknown) => unknown) | undefined;
    onLayout: (event: unknown) => unknown;
  };
  useReplayTarget(
    surfaceId: number,
    spec?: {
      roleCode?: string;
      testId?: string | null;
      viewKind?: string;
      parent?: number;
      privacy?: PrivacyLevel | null;
      pointerEvents?: "auto" | "none" | "box_none" | "box_only";
      existingRef?: unknown;
      onLayout?: (event: unknown) => unknown;
    }
  ): {
    ref: (viewRef: unknown) => void;
    onLayout: (layoutEvent: unknown) => unknown;
    getNodeRef: () => NodeRefToken | null;
  };
  wrapScroll<T extends (...args: any[]) => any>(
    surfaceId: number,
    getNodeRef: (() => NodeRefToken | null) | NodeRefToken | null,
    originalOnScroll?: T
  ): T;
  wrapInput<T extends (...args: any[]) => any>(
    surfaceId: number,
    getNodeRef: (() => NodeRefToken | null) | NodeRefToken | null,
    inputOptions?: {
      secure?: boolean;
      masked?: boolean;
      testId?: string | null;
      privacy?: PrivacyLevel | null;
      allowNonSensitiveLen?: boolean;
    },
    originalOnChange?: T
  ): T;
  wrapPress<T extends (...args: any[]) => any>(
    surfaceId: number,
    getNodeRef: (() => NodeRefToken | null) | NodeRefToken | null,
    originalOnPress?: T
  ): T;
  recordViewportInsets(
    surfaceId: number,
    viewport: {
      w?: number;
      h?: number;
      safeArea?: [number, number, number, number];
      keyboard?: [number, number, number, number];
      scaleFactor?: number;
    }
  ): number;
  getBufferedEvents(): Array<Record<string, unknown>>;
  clearBuffer(): void;
};
export function SurfaceObserverRootProps(
  client: ReturnType<typeof createReplayClient>,
  surfaceId: number,
  props?: Record<string, unknown>
): ReturnType<ReturnType<typeof createReplayClient>["buildSurfaceRootProps"]>;
