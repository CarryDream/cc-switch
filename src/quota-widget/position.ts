import type { DockEdge, WidgetDock, WidgetPosition } from "./api";

/** 窗口位置记在 localStorage（物理像素），所有窗口共享同一存储。 */
const POSITION_KEY = "cc-switch-quota-widget-position";
/** 是否始终置顶（默认开启）。 */
const ALWAYS_ON_TOP_KEY = "cc-switch-quota-widget-always-on-top";
/** 贴边胶囊停靠状态（边缘与物理坐标）。 */
const DOCK_KEY = "cc-switch-quota-widget-dock";
/** 贴边胶囊手动指定的模型/供应商 key（点击圆点或滚轮切换后持久化）。 */
const CAPSULE_TARGET_KEY = "cc-switch-quota-widget-capsule-target";
/** 过滤 Windows 最小化 / 显示桌面时的异常哨兵坐标（如 -32000）。 */
const MIN_VALID_COORD = -10_000;

function isDockEdge(value: unknown): value is DockEdge {
  return value === "left" || value === "right" || value === "top";
}

export function readSavedPosition(): WidgetPosition | null {
  try {
    const raw = window.localStorage.getItem(POSITION_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as { x?: unknown; y?: unknown };
    if (
      typeof parsed.x === "number" &&
      Number.isFinite(parsed.x) &&
      typeof parsed.y === "number" &&
      Number.isFinite(parsed.y) &&
      parsed.x > MIN_VALID_COORD &&
      parsed.y > MIN_VALID_COORD
    ) {
      return { x: Math.round(parsed.x), y: Math.round(parsed.y) };
    }
  } catch {
    // 读不到就回默认位置（主屏右上角）
  }
  return null;
}

export function savePosition(x: number, y: number): void {
  if (
    !Number.isFinite(x) ||
    !Number.isFinite(y) ||
    x <= MIN_VALID_COORD ||
    y <= MIN_VALID_COORD
  ) {
    return;
  }
  try {
    window.localStorage.setItem(
      POSITION_KEY,
      JSON.stringify({ x: Math.round(x), y: Math.round(y) }),
    );
  } catch {
    // 记不住也不影响使用
  }
}

export function clearSavedPosition(): void {
  try {
    window.localStorage.removeItem(POSITION_KEY);
  } catch {
    // 清不掉也不影响使用
  }
}

export function readSavedAlwaysOnTop(): boolean {
  try {
    return window.localStorage.getItem(ALWAYS_ON_TOP_KEY) !== "false";
  } catch {
    return true;
  }
}

export function saveAlwaysOnTop(alwaysOnTop: boolean): void {
  try {
    window.localStorage.setItem(ALWAYS_ON_TOP_KEY, String(alwaysOnTop));
  } catch {
    // 记不住也不影响使用
  }
}

export function readSavedDock(): WidgetDock | null {
  try {
    const raw = window.localStorage.getItem(DOCK_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as {
      edge?: unknown;
      x?: unknown;
      y?: unknown;
    };
    if (
      isDockEdge(parsed.edge) &&
      typeof parsed.x === "number" &&
      Number.isFinite(parsed.x) &&
      typeof parsed.y === "number" &&
      Number.isFinite(parsed.y) &&
      parsed.x > MIN_VALID_COORD &&
      parsed.y > MIN_VALID_COORD
    ) {
      return {
        edge: parsed.edge,
        x: Math.round(parsed.x),
        y: Math.round(parsed.y),
      };
    }
  } catch {
    // 读不到默认自由悬浮
  }
  return null;
}

export function saveDock(dock: WidgetDock): void {
  if (
    !isDockEdge(dock.edge) ||
    !Number.isFinite(dock.x) ||
    !Number.isFinite(dock.y) ||
    dock.x <= MIN_VALID_COORD ||
    dock.y <= MIN_VALID_COORD
  ) {
    return;
  }
  try {
    window.localStorage.setItem(
      DOCK_KEY,
      JSON.stringify({
        edge: dock.edge,
        x: Math.round(dock.x),
        y: Math.round(dock.y),
      }),
    );
  } catch {
    // 记不住也不影响使用
  }
}

export function clearSavedDock(): void {
  try {
    window.localStorage.removeItem(DOCK_KEY);
  } catch {
    // 清不掉也不影响使用
  }
}

export function readSavedCapsuleTarget(): string | null {
  try {
    const raw = window.localStorage.getItem(CAPSULE_TARGET_KEY);
    return raw && raw.trim().length > 0 ? raw : null;
  } catch {
    return null;
  }
}

export function saveCapsuleTarget(key: string): void {
  if (!key) return;
  try {
    window.localStorage.setItem(CAPSULE_TARGET_KEY, key);
  } catch {
    // 记不住也不影响使用
  }
}

export function clearSavedCapsuleTarget(): void {
  try {
    window.localStorage.removeItem(CAPSULE_TARGET_KEY);
  } catch {
    // 清不掉也不影响使用
  }
}
