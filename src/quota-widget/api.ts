import { invoke } from "@tauri-apps/api/core";
import type {
  PanelApp,
  PanelLink,
  PanelProvider,
  PanelQuota,
  PanelQuotaLine,
  PanelRow,
  PanelTexts,
  TrayPanelState,
} from "@/tray-panel/api";
import type {
  TipAnchor,
  TipPlacement,
  TipRenderPacket,
  WidgetTipPayload,
  WidgetTodayUsage,
} from "./tipTypes";

export type {
  PanelApp,
  PanelLink,
  PanelProvider,
  PanelQuota,
  PanelQuotaLine,
  PanelRow,
  PanelTexts,
  TipAnchor,
  TipPlacement,
  TipRenderPacket,
  TrayPanelState,
  WidgetTipPayload,
  WidgetTodayUsage,
};
export type {
  TipOverviewRow,
  TipTierLine,
  TipTodayBlock,
  TipTone,
} from "./tipTypes";

/** 后端状态（切换供应商、刷新额度、切换语言等）更新后推给悬浮窗的事件。 */
export const WIDGET_CHANGED_EVENT = "quota-widget-changed";
/** 悬浮窗显示/隐藏状态切换事件，隐藏时暂停轮询、重新露面时立刻恢复。 */
export const WIDGET_VISIBILITY_EVENT = "quota-widget-visibility";
/** 拖动中贴近外边缘（吸附预览）或胶囊拖离边缘（脱离就绪）时后端推送的提示事件。 */
export const WIDGET_DOCK_HINT_EVENT = "quota-widget-dock-hint";
/** 悬浮窗形态（自由悬浮 / 贴边胶囊 / 贴边预览）切换后后端推送的状态同步事件。 */
export const WIDGET_MODE_CHANGED_EVENT = "quota-widget-mode-changed";
/** 独立自定义 Tip 窗口接收最新展示数据的事件。 */
export const WIDGET_TIP_DATA_EVENT = "quota-widget-tip-data";
/** 后端兜底隐藏自定义 Tip 时推送给主悬浮窗的同步事件。 */
export const WIDGET_TIP_HIDDEN_EVENT = "quota-widget-tip-hidden";
/** 后端写入新使用日志后全局广播的防抖刷新事件。 */
export const USAGE_LOG_RECORDED_EVENT = "usage-log-recorded";

export type DockEdge = "left" | "right" | "top";
export type WidgetMode = "floating" | "docked" | "peeking";

export interface WidgetDock {
  edge: DockEdge;
  x: number;
  y: number;
}

export interface WidgetDockHint {
  previewEdge: DockEdge | null;
  undockReady: boolean;
}

export interface WidgetModeChanged {
  mode: WidgetMode;
  dock: WidgetDock | null;
  position: WidgetPosition | null;
}

export interface WidgetReadyOptions {
  alwaysOnTop?: boolean;
  locked?: boolean;
  dock?: WidgetDock | null;
}

export interface WidgetVisibility {
  visible: boolean;
  texts: PanelTexts;
}

/** 存下的窗口位置（物理像素，`onMoved` 给什么存什么）。 */
export interface WidgetPosition {
  x: number;
  y: number;
}

/** Antigravity 额度的一档（后端 `subscription::QuotaTier`）。 */
export interface AgyQuotaTier {
  /** 窗口标识：five_hour、seven_day、agy_gemini_argon_weekly 等 */
  name: string;
  /** 使用百分比 0–100 */
  utilization: number;
  /** ISO 8601 重置时间 */
  resetsAt: string | null;
}

/** 后端 `subscription::SubscriptionQuota` 里悬浮窗用到的字段。 */
export interface AgyAccountQuota {
  success: boolean;
  tiers: AgyQuotaTier[];
  error?: string | null;
  credentialStatus?: string;
}

/** 后端 `quota_widget_ready` / `quota_widget_appearance` 的回执：玻璃模式、平台。 */
export interface WidgetGlass {
  glass: "native" | "acrylic" | "frosted";
  platform: string;
}

/** `quota_widget_ready` 额外带上首帧文案与窗口态（悬浮窗不加载界面的 i18n）。 */
export interface WidgetReady extends WidgetGlass {
  texts: PanelTexts;
  alwaysOnTop?: boolean;
  mode?: WidgetMode;
  dock?: WidgetDock | null;
}

/** 前端发往后端的 Tip 显隐请求单调递增序号，防止异步 `tipShow` 与同步 `tipHide` 乱序竞态。 */
let tipClientSeq = 0;

export const quotaWidgetApi = {
  /** 与托盘面板同一份数据 */
  state: () => invoke<TrayPanelState>("tray_panel_state"),
  /** 刷新各家额度（写缓存），随后 `state` 取新数据 */
  refresh: () => invoke<void>("quota_widget_refresh"),
  /** 仅取玻璃模式、平台与首帧文案，不展示窗口（冷启动先渲染真实高度再 ready） */
  bootstrap: () => invoke<WidgetReady>("quota_widget_bootstrap"),
  /** 前端加载完成：摆好位置、置顶/锁定/贴边态和尺寸后显示，拿回玻璃模式与首帧文案 */
  ready: (
    position: WidgetPosition | null,
    width: number,
    height: number,
    options?: WidgetReadyOptions,
  ) =>
    invoke<WidgetReady>("quota_widget_ready", {
      position,
      width,
      height,
      alwaysOnTop: options?.alwaysOnTop,
      locked: options?.locked,
      dock: options?.dock ?? null,
    }),
  appearance: (dark: boolean) =>
    invoke<WidgetGlass>("quota_widget_appearance", { dark }),
  /** 内容变了：窗口跟着改尺寸 */
  layout: (width: number, height: number) =>
    invoke<void>("quota_widget_layout", { width, height }),
  /** 切换悬浮窗是否始终置顶显示 */
  setAlwaysOnTop: (alwaysOnTop: boolean) =>
    invoke<void>("quota_widget_set_always_on_top", { alwaysOnTop }),
  /** 同步位置锁定状态给后端（锁定时禁用自动吸附/脱离） */
  setLocked: (locked: boolean) =>
    invoke<void>("quota_widget_set_locked", { locked }),
  /** 主动吸附收起到指定边缘（省略则自动选择最近的可吸附外边缘） */
  dock: (edge?: DockEdge) =>
    invoke<void>("quota_widget_dock", { edge: edge ?? null }),
  /** 取消贴边，展开为自由悬浮卡片 */
  undock: () => invoke<void>("quota_widget_undock"),
  /** 单击贴边胶囊：在边缘原地展开完整卡片预览 */
  peek: () => invoke<void>("quota_widget_peek"),
  /** 贴边预览失焦 / 按 Esc / 点击按钮：折回原贴边胶囊 */
  collapsePeek: (force = false) =>
    invoke<void>("quota_widget_collapse_peek", { force }),
  /** 重置窗口到默认位置（主屏右上角工作区） */
  resetPosition: (width: number, height: number) =>
    invoke<void>("quota_widget_reset_position", { width, height }),
  /** 双击卡片或右键菜单：打开主窗口 */
  showMain: () => invoke<void>("quota_widget_show_main"),
  /** 右键菜单隐藏悬浮窗并同步托盘开关状态 */
  hide: () => invoke<void>("quota_widget_hide"),
  /** Antigravity 当前登录号的额度（支持 10s 缓存去抖，手动刷新传 force=true） */
  agyQuota: (force = false) =>
    invoke<AgyAccountQuota>("quota_widget_agy_quota", { force }),
  /** 当天总用量汇总（本地零点至今，与主界面/托盘统计同源） */
  todayUsage: () => invoke<WidgetTodayUsage>("quota_widget_today_usage"),
  /** 请求显示或更新独立穿透式自定义 Tip 窗口 */
  tipShow: (
    payload: WidgetTipPayload,
    anchor?: TipAnchor | null,
    placement: TipPlacement = "auto",
  ) =>
    invoke<void>("quota_widget_tip_show", {
      payload,
      anchor: anchor ?? null,
      placement,
      clientSeq: ++tipClientSeq,
    }),
  /** 隐藏独立自定义 Tip 窗口 */
  tipHide: () =>
    invoke<void>("quota_widget_tip_hide", {
      clientSeq: ++tipClientSeq,
    }),
  /** 自定义 Tip 窗口冷启动首帧拉取数据包 */
  tipBootstrap: () =>
    invoke<TipRenderPacket | null>("quota_widget_tip_bootstrap"),
  /** 自定义 Tip 窗口回报真实尺寸并无焦点定位显现 */
  tipLayout: (seq: number, width: number, height: number) =>
    invoke<void>("quota_widget_tip_layout", { seq, width, height }),
};
