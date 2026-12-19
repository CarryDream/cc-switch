import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent,
  type WheelEvent,
} from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  USAGE_LOG_RECORDED_EVENT,
  WIDGET_CHANGED_EVENT,
  WIDGET_DOCK_HINT_EVENT,
  WIDGET_MODE_CHANGED_EVENT,
  WIDGET_TIP_HIDDEN_EVENT,
  WIDGET_VISIBILITY_EVENT,
  quotaWidgetApi,
  type AgyQuotaTier,
  type DockEdge,
  type PanelApp,
  type PanelQuota,
  type PanelQuotaLine,
  type PanelTexts,
  type TipAnchor,
  type TipPlacement,
  type TipTierLine,
  type TipTodayBlock,
  type TrayPanelState,
  type WidgetDock,
  type WidgetDockHint,
  type WidgetMode,
  type WidgetModeChanged,
  type WidgetTipPayload,
  type WidgetTodayUsage,
  type WidgetVisibility,
} from "./api";
import { formatResetIn, formatResetWhen } from "./formatReset";
import { formatWidgetCost, formatWidgetTokens } from "./formatUsage";
import {
  clearSavedDock,
  clearSavedPosition,
  readSavedAlwaysOnTop,
  readSavedCapsuleTarget,
  readSavedDock,
  readSavedPosition,
  saveAlwaysOnTop,
  saveCapsuleTarget,
  saveDock,
  savePosition,
} from "./position";
import { useWidgetTheme } from "./useWidgetTheme";
import {
  QuotaBar,
  quotaTone,
  type QuotaBarVariant,
  type QuotaTone,
} from "./QuotaBar";

/** 数据多久主动刷新一次（刷新缓存 → 取状态）。 */
const REFRESH_INTERVAL = 60_000;
/** 重置倒计时多久跳一格。 */
const CLOCK_TICK = 30_000;
/** 尺寸回报、位置保存的去抖。 */
const REPORT_DEBOUNCE = 80;
const SAVE_DEBOUNCE = 300;
/** 冷启动最多等待真实内容渲染的兜底超时（毫秒），避免慢首帧长期不显窗。 */
const REVEAL_FALLBACK_MS = 150;
/** 双击判定窗口（毫秒）与最大允许位移（像素）：拖动区域会吞掉系统 dblclick，自己按 mousedown 认。 */
const DBLCLICK_MS = 350;
const DBLCLICK_MAX_MOVE = 4;
/** 单击展开详情前短暂等待，若紧接着触发双击则取消展开改为打开主窗口。 */
const EXPAND_CLICK_DELAY_MS = 220;
/** 点击重置位置后短时间内忽略系统回抛的 onMoved，保持 localStorage 清空状态。 */
const RESET_SAVE_SUPPRESS_MS = 600;
/** 贴边胶囊按下后位移达到该阈值（像素）再交给系统原生拖拽，未达阈值则视为单击展开预览。 */
const CAPSULE_DRAG_THRESHOLD = 5;
/** 贴边胶囊滚轮切换节流间隔（毫秒），防止触控板惯性一次连跳多项。 */
const CAPSULE_WHEEL_THROTTLE_MS = 120;
/** 胶囊最多同时展示的可点击圆点数（超过时以选中项为中心滑动窗口，滚轮可遍历全部）。 */
const CAPSULE_MAX_VISIBLE_DOTS = 6;
/** 贴边态冷启动传给后端的默认展开卡片尺寸占位（展开后由 useLayoutEffect 按实测高度修正）。 */
const DEFAULT_CARD_WIDTH = 268;
const DEFAULT_CARD_HEIGHT = 84;
/** `usage-log-recorded` 刷新今日用量的前端防抖间隔（毫秒）。 */
const TODAY_USAGE_DEBOUNCE_MS = 500;
/** 悬停触发自定义 Tip 的默认延迟（毫秒；已有 Tip 打开时切换元素零延迟）。 */
const TIP_SHOW_DELAY_MS = 180;
/** Antigravity 额度多久问一次：每次都是实打实的网络请求，不能跟主刷新一样勤。 */
const AGY_REFRESH_INTERVAL = 300_000;
/** 重新显示悬浮窗时，距上次 AGY 查询超过该间隔才顺带补查。 */
const AGY_RESUME_STALE_MS = 60_000;
/** 记住用户偏好的额度视图：默认双轨，点击底部「双轨 / 5 小时 / 每周」可切换。 */
const TIER_VIEW_KEY = "cc-switch-quota-widget-tier-view";
/** 记住是否锁定窗口位置（禁止拖拽）。 */
const LOCKED_KEY = "cc-switch-quota-widget-locked";
/** 记住背景透明度档位：轻透 / 均衡 / 实底。 */
const OPACITY_KEY = "cc-switch-quota-widget-opacity";

export type TierView = "dual" | "five_hour" | "weekly";
export type WidgetOpacity = "light" | "balanced" | "solid";

function readSavedTierView(): TierView {
  try {
    const raw = window.localStorage.getItem(TIER_VIEW_KEY);
    if (raw === "five_hour" || raw === "weekly" || raw === "dual") return raw;
  } catch {
    // 读不到默认双轨
  }
  return "dual";
}

function saveTierView(view: TierView): void {
  try {
    window.localStorage.setItem(TIER_VIEW_KEY, view);
  } catch {
    // 记不住也不影响使用
  }
}

function readSavedLocked(): boolean {
  try {
    return window.localStorage.getItem(LOCKED_KEY) === "true";
  } catch {
    return false;
  }
}

function saveLocked(locked: boolean): void {
  try {
    window.localStorage.setItem(LOCKED_KEY, String(locked));
  } catch {
    // 记不住也不影响使用
  }
}

function readSavedOpacity(): WidgetOpacity {
  try {
    const raw = window.localStorage.getItem(OPACITY_KEY);
    if (raw === "light" || raw === "balanced" || raw === "solid") return raw;
  } catch {
    // 读不到默认均衡
  }
  return "balanced";
}

function saveOpacity(opacity: WidgetOpacity): void {
  try {
    window.localStorage.setItem(OPACITY_KEY, opacity);
  } catch {
    // 记不住也不影响使用
  }
}

function cx(...classes: Array<string | false | null | undefined>): string {
  return classes.filter(Boolean).join(" ");
}

function clampPct(value: number): number {
  return Number.isFinite(value)
    ? Math.max(0, Math.min(100, Math.round(value)))
    : 0;
}

function measureElement(el: HTMLElement | null): {
  width: number;
  height: number;
} {
  if (!el) return { width: DEFAULT_CARD_WIDTH, height: DEFAULT_CARD_HEIGHT };
  const rect = el.getBoundingClientRect();
  const width =
    rect.width > 0
      ? Math.ceil(rect.width)
      : el.offsetWidth || DEFAULT_CARD_WIDTH;
  const height =
    rect.height > 0
      ? Math.ceil(rect.height)
      : el.offsetHeight || DEFAULT_CARD_HEIGHT;
  return { width, height };
}

function formatDurationMinutes(
  totalMinutes: number,
  texts: PanelTexts,
): string {
  const mins = Math.max(1, Math.floor(totalMinutes));
  const days = Math.floor(mins / 1440);
  const hours = Math.floor((mins % 1440) / 60);
  const minutes = mins % 60;
  const unit = (template: string, n: number) =>
    template.replace("{n}", String(n));
  const parts =
    days > 0
      ? [
          unit(texts.durationDays, days),
          hours > 0 && unit(texts.durationHours, hours),
        ]
      : hours > 0
        ? [
            unit(texts.durationHours, hours),
            minutes > 0 && unit(texts.durationMinutes, minutes),
          ]
        : [unit(texts.durationMinutes, minutes)];
  return parts.filter(Boolean).join(texts.durationSep);
}

function formatUpdatedStatus(
  isRefreshing: boolean,
  lastUpdatedAt: number | null,
  now: number,
  texts: PanelTexts,
): string | undefined {
  if (isRefreshing) return texts.refreshing;
  if (lastUpdatedAt == null) return undefined;
  const elapsedMs = Math.max(0, now - lastUpdatedAt);
  if (elapsedMs < 60_000) return texts.updatedJustNow;
  const when = formatDurationMinutes(Math.floor(elapsedMs / 60_000), texts);
  return texts.updatedAgo.replace("{when}", when);
}

interface QuotaTarget {
  key: string;
  name: string;
  /** 多个应用下供应商重名时展示的应用简称，避免两行无法分辨。 */
  appTag?: string;
  quota: PanelQuota;
  attention?: boolean;
}

/**
 * 主行：某一档用尽（0%）时它就是瓶颈，优先显示它（0% 红色 + 该档的重置倒计时）；
 * 否则 5 小时那档优先，再退到第一条有百分比的行或第一条文本/余额行。
 */
function primaryLine(lines: PanelQuotaLine[]): PanelQuotaLine | null {
  if (!lines || lines.length === 0) return null;
  return (
    lines.find((line) => line.left != null && line.left <= 0) ??
    lines.find((line) => line.tier === "five_hour") ??
    lines.find((line) => line.left != null) ??
    lines[0]
  );
}

interface TierRef {
  left: number;
  resetsAt: string | null;
}

/**
 * 双档行的瓶颈档：剩余更少者为真实可用量。
 * 当两档同为 0%（都已用尽）时，取重置时间更晚的一档（通常是周额度），因为那才是真正恢复可用的时刻。
 */
function pickBottleneck<T extends TierRef>(fiveHour: T, weekly: T): T {
  if (fiveHour.left < weekly.left) return fiveHour;
  if (weekly.left < fiveHour.left) return weekly;
  if (fiveHour.left === 0) {
    const t5 = fiveHour.resetsAt ? Date.parse(fiveHour.resetsAt) : Number.NaN;
    const tw = weekly.resetsAt ? Date.parse(weekly.resetsAt) : Number.NaN;
    if (Number.isFinite(tw) && (!Number.isFinite(t5) || tw > t5)) {
      return weekly;
    }
  }
  return fiveHour;
}

function isAgyFiveHour(name: string): boolean {
  return name.includes("five_hour") || name.includes("5h");
}

function isAgyWeekly(name: string): boolean {
  return (
    name.includes("seven_day") ||
    name === "weekly_limit" ||
    name.includes("weekly") ||
    name.includes("week")
  );
}

/** Antigravity 额度的档位名 → 本地档名（单独区分 Argon 周额度，避免 tooltip 重名）。 */
function agyTierLabel(name: string, texts: PanelTexts): string {
  if (name.includes("argon")) return `Argon ${texts.tierWeekly}`;
  if (isAgyFiveHour(name)) return texts.tierFiveHour;
  if (isAgyWeekly(name)) return texts.tierWeekly;
  return name;
}

function pickWorstWeeklyTier(tiers: AgyQuotaTier[]): AgyQuotaTier | undefined {
  const weeklies = tiers.filter((t) => isAgyWeekly(t.name));
  if (weeklies.length === 0) return undefined;
  return weeklies.reduce((worst, cur) => {
    const worstLeft = clampPct(100 - worst.utilization);
    const curLeft = clampPct(100 - cur.utilization);
    if (curLeft < worstLeft) return cur;
    if (curLeft === worstLeft && curLeft === 0) {
      const tw = worst.resetsAt ? Date.parse(worst.resetsAt) : Number.NaN;
      const tc = cur.resetsAt ? Date.parse(cur.resetsAt) : Number.NaN;
      if (Number.isFinite(tc) && (!Number.isFinite(tw) || tc > tw)) {
        return cur;
      }
    }
    return worst;
  });
}

interface AgyGroup {
  key: string;
  name: string;
  tiers: AgyQuotaTier[];
}

function splitAgyGroups(tiers: AgyQuotaTier[] | null): AgyGroup[] {
  if (!tiers || tiers.length === 0) return [];
  const claudeTiers = tiers.filter(
    (t) =>
      t.name.includes("third_party") ||
      t.name.includes("3p") ||
      t.name.includes("claude"),
  );
  const geminiTiers = tiers.filter((t) => t.name.includes("gemini"));
  if (claudeTiers.length > 0 && geminiTiers.length > 0) {
    return [
      {
        key: "agy-claude",
        name: "Antigravity (Claude)",
        tiers: claudeTiers,
      },
      {
        key: "agy-gemini",
        name: "Antigravity (Gemini)",
        tiers: geminiTiers,
      },
    ];
  }
  return [{ key: "agy-single", name: "Antigravity", tiers }];
}

function hasDualQuota(quota: PanelQuota): boolean {
  const has5h = quota.lines.some(
    (line) => line.tier === "five_hour" && line.left != null,
  );
  const hasWeekly = quota.lines.some(
    (line) => line.tier === "weekly" && line.left != null,
  );
  return has5h && hasWeekly;
}

function hasDualAgy(tiers: AgyQuotaTier[] | null): boolean {
  return splitAgyGroups(tiers).some(
    (group) =>
      group.tiers.some((t) => isAgyFiveHour(t.name)) &&
      group.tiers.some((t) => isAgyWeekly(t.name)),
  );
}

function anchorFromElement(el: Element | null): TipAnchor | null {
  if (!el) return null;
  const rect = el.getBoundingClientRect();
  if (rect.width <= 0 && rect.height <= 0) return null;
  return {
    x: rect.left,
    y: rect.top,
    width: rect.width,
    height: rect.height,
  };
}

function todayBreakdownLabels(
  texts: PanelTexts | null,
): [string, string, string, string] {
  if (texts?.durationHours.includes("小时")) {
    return ["输入", "输出", "缓存读", "缓存写"];
  }
  if (texts?.durationHours.includes("小時")) {
    return ["輸入", "輸出", "快取讀", "快取寫"];
  }
  if (texts?.durationHours.includes("時間")) {
    return ["入力", "出力", "キャッシュ読", "キャッシュ書"];
  }
  if (texts?.durationHours.includes("시간")) {
    return ["입력", "출력", "캐시 읽기", "캐시 쓰기"];
  }
  return ["Input", "Output", "Cache read", "Cache write"];
}

function buildTodayTipBlock(
  usage: WidgetTodayUsage | null,
  texts: PanelTexts | null,
): TipTodayBlock | null {
  if (!usage) return null;
  const label = texts?.todayUsage ?? "Today";
  const tokensText = formatWidgetTokens(usage.realTotalTokens);
  const requestsText =
    usage.totalRequests > 0
      ? (texts?.todayRequests ?? "{count} req").replace(
          "{count}",
          String(usage.totalRequests),
        )
      : null;
  const costText = formatWidgetCost(usage.totalCost);
  const [inLabel, outLabel, cacheReadLabel, cacheWriteLabel] =
    todayBreakdownLabels(texts);
  const breakdown: Array<{ label: string; value: string }> = [
    { label: inLabel, value: formatWidgetTokens(usage.totalInputTokens) },
    { label: outLabel, value: formatWidgetTokens(usage.totalOutputTokens) },
  ];
  if (usage.totalCacheReadTokens > 0) {
    breakdown.push({
      label: cacheReadLabel,
      value: formatWidgetTokens(usage.totalCacheReadTokens),
    });
  }
  if (usage.totalCacheCreationTokens > 0) {
    breakdown.push({
      label: cacheWriteLabel,
      value: formatWidgetTokens(usage.totalCacheCreationTokens),
    });
  }
  return { label, tokensText, requestsText, costText, breakdown };
}

function lineLabel(line: PanelQuotaLine | null, texts: PanelTexts): string {
  if (!line) return "";
  if (line.tier === "five_hour") return texts.tierFiveHour;
  if (line.tier === "weekly") return texts.tierWeekly;
  return line.text;
}

function pctToneClass(pct: number | null): string | undefined {
  if (pct == null) return undefined;
  const tone = quotaTone(pct);
  if (tone === "danger") return "qw-danger";
  if (tone === "warn") return "qw-warn";
  if (tone === "low") return "qw-low";
  return undefined;
}

function LockIcon() {
  return (
    <svg
      className="qw-lock-icon"
      viewBox="0 0 12 12"
      width="10"
      height="10"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M3.75 5.25V3.75a2.25 2.25 0 0 1 4.5 0v1.5"
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinecap="round"
      />
      <rect
        x="2.5"
        y="5.25"
        width="7"
        height="5"
        rx="1.4"
        stroke="currentColor"
        strokeWidth="1.25"
      />
    </svg>
  );
}

function PinOffIcon() {
  return (
    <svg
      className="qw-pin-icon"
      viewBox="0 0 12 12"
      width="10"
      height="10"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M7.5 2.25 9.75 4.5 7.9 6.35l.35 1.9L6 6 3.75 8.25 2.5 9.5M4.5 4.5 6.35 2.65"
        stroke="currentColor"
        strokeWidth="1.15"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <path
        d="M2.25 2.25 9.75 9.75"
        stroke="currentColor"
        strokeWidth="1.2"
        strokeLinecap="round"
      />
    </svg>
  );
}

function EdgeCollapseIcon({ edge }: { edge: DockEdge }) {
  const path =
    edge === "left"
      ? "M3 2.5v7M8.75 3.25 5.5 6l3.25 2.75"
      : edge === "right"
        ? "M9 2.5v7M3.25 3.25 6.5 6 3.25 8.75"
        : "M2.5 3h7M3.25 8.75 6 5.5l2.75 3.25";
  return (
    <svg
      className="qw-edge-icon"
      viewBox="0 0 12 12"
      width="10"
      height="10"
      fill="none"
      aria-hidden="true"
    >
      <path
        d={path}
        stroke="currentColor"
        strokeWidth="1.25"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function CheckIcon() {
  return (
    <svg
      className="qw-menu-check"
      viewBox="0 0 12 12"
      width="10"
      height="10"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M2.5 6.25 4.9 8.65 9.5 3.6"
        stroke="currentColor"
        strokeWidth="1.4"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

type CapsuleTone = QuotaTone | "balance" | "neutral";

interface CapsuleItem {
  key: string;
  name: string;
  subtitle?: string | null;
  /** 当前卡片视图下展示的主百分比（双轨为瓶颈值，5h/周为对应档位值；余额/纯文本为 null） */
  pct: number | null;
  /** 非百分比项的展示文案（如余额金额） */
  valueText: string;
  /** 迷你进度条实心填充值：严格与当前展示的瓶颈百分比一致 */
  barLeft: number | null;
  /** 与卡片同步的进度条变体（仅每周视图高/中余量使用靛紫专属色阶） */
  variant: QuotaBarVariant;
  /** 语义健康色阶（驱动进度条、选中圆点与告警读数着色） */
  tone: CapsuleTone;
  /** 是否存在可用余量（未手动指定时优先跳过 0% 耗尽项） */
  usable: boolean;
  /** 主档位重置倒计时简写 */
  resetText: string | null;
  /** 胶囊总览 Tip 中的次级分档摘要（如 `5 小时 100% · 每周 22%`） */
  subline: string | null;
  /** 悬停圆点或卡片行时展示的完整分档明细 */
  tiers: TipTierLine[];
  /** 额外元信息（如可重置次数） */
  meta: string | null;
  /** 备注或错误信息 */
  note: string | null;
  isError?: boolean;
  /** 无障碍读屏标签（不再用作浏览器原生 title） */
  tooltip: string;
}

interface CapsuleSummary {
  items: CapsuleItem[];
  visibleDots: CapsuleItem[];
  activeItem: CapsuleItem | null;
  activeIndex: number;
  tooltip: string;
}

function buildQuotaTierLines(
  quota: PanelQuota,
  texts: PanelTexts | null,
  now: number,
  bottleneckLine: PanelQuotaLine | null,
): TipTierLine[] {
  const safeTexts = texts;
  return quota.lines.map((line) => {
    const resetText =
      line.resetsAt && safeTexts
        ? formatResetIn(line.resetsAt, now, safeTexts)
        : null;
    if (line.left != null) {
      const pct = clampPct(line.left);
      const label = safeTexts ? lineLabel(line, safeTexts) : (line.tier ?? "");
      return {
        label,
        pct,
        valueText: `${pct}%`,
        resetText,
        tone: quotaTone(pct),
        variant: line.tier === "weekly" ? "weekly" : "default",
        isBottleneck: bottleneckLine != null && line === bottleneckLine,
      };
    }
    if (line.emphasis) {
      const prefix = line.text.replace(line.emphasis, "").trim() || line.text;
      return {
        label: prefix,
        pct: null,
        valueText: line.emphasis,
        resetText,
        tone: line.warn ? "danger" : "balance",
      };
    }
    return {
      label: line.text,
      pct: null,
      valueText: "",
      resetText,
      tone: line.warn ? "danger" : "neutral",
    };
  });
}

function buildAgyTierLines(
  tiers: AgyQuotaTier[],
  texts: PanelTexts | null,
  now: number,
  bottleneckName: string | null,
): TipTierLine[] {
  return tiers.map((tier) => {
    const pct = clampPct(100 - tier.utilization);
    const label = texts ? agyTierLabel(tier.name, texts) : tier.name;
    const resetText =
      tier.resetsAt && texts ? formatResetIn(tier.resetsAt, now, texts) : null;
    return {
      label,
      pct,
      valueText: `${pct}%`,
      resetText,
      tone: quotaTone(pct),
      variant: isAgyWeekly(tier.name) ? "weekly" : "default",
      isBottleneck: bottleneckName != null && tier.name === bottleneckName,
    };
  });
}

function buildQuotaCapsuleItem(
  target: QuotaTarget,
  tierView: TierView,
  texts: PanelTexts | null,
  now: number,
): CapsuleItem {
  const name = target.appTag
    ? `${target.name} (${target.appTag})`
    : target.name;
  const quota = target.quota;
  const fiveHourLine = quota.lines.find(
    (line) => line.tier === "five_hour" && line.left != null,
  );
  const weeklyLine = quota.lines.find(
    (line) => line.tier === "weekly" && line.left != null,
  );
  const fiveHourLabel = texts?.tierFiveHour ?? "5h";
  const weeklyLabel = texts?.tierWeekly ?? "7d";
  const meta =
    quota.resetCredits != null && texts
      ? texts.resetCredits.replace("{count}", String(quota.resetCredits))
      : null;

  if (tierView === "dual" && fiveHourLine && weeklyLine) {
    const fiveLeft = clampPct(fiveHourLine.left!);
    const weekLeft = clampPct(weeklyLine.left!);
    const bottleneck = pickBottleneck(
      {
        left: fiveLeft,
        resetsAt: fiveHourLine.resetsAt,
        line: fiveHourLine,
      },
      {
        left: weekLeft,
        resetsAt: weeklyLine.resetsAt,
        line: weeklyLine,
      },
    );
    const resetText =
      bottleneck.resetsAt && texts
        ? formatResetWhen(bottleneck.resetsAt, now, texts)
        : null;
    return {
      key: target.key,
      name,
      subtitle: target.appTag ?? null,
      pct: bottleneck.left,
      valueText: `${bottleneck.left}%`,
      barLeft: bottleneck.left,
      variant: "default",
      tone: quotaTone(bottleneck.left),
      usable: bottleneck.left > 0,
      resetText,
      subline: `5h ${fiveLeft}% · 7d ${weekLeft}%`,
      tiers: buildQuotaTierLines(quota, texts, now, bottleneck.line),
      meta,
      note: quota.note,
      tooltip: `${name} · ${fiveHourLabel} ${fiveLeft}% · ${weeklyLabel} ${weekLeft}%`,
    };
  }

  const focused =
    tierView === "five_hour"
      ? (fiveHourLine ?? null)
      : tierView === "weekly"
        ? (weeklyLine ?? null)
        : null;
  const primary = focused ?? primaryLine(quota.lines);
  const variant: QuotaBarVariant =
    tierView === "weekly" && weeklyLine ? "weekly" : "default";

  if (primary?.left != null) {
    const pct = clampPct(primary.left);
    const tierTag =
      primary.tier === "five_hour"
        ? fiveHourLabel
        : primary.tier === "weekly"
          ? weeklyLabel
          : null;
    const resetText =
      primary.resetsAt && texts
        ? formatResetWhen(primary.resetsAt, now, texts)
        : null;
    return {
      key: target.key,
      name,
      subtitle: target.appTag ?? null,
      pct,
      valueText: `${pct}%`,
      barLeft: pct,
      variant,
      tone: quotaTone(pct),
      usable: pct > 0,
      resetText,
      subline: null,
      tiers: buildQuotaTierLines(quota, texts, now, primary),
      meta,
      note: quota.note,
      tooltip: tierTag ? `${name} · ${tierTag} ${pct}%` : `${name} · ${pct}%`,
    };
  }

  const valueText = primary?.emphasis ?? primary?.text ?? "—";
  const tone: CapsuleTone = primary?.warn
    ? "danger"
    : primary?.emphasis
      ? "balance"
      : "neutral";
  return {
    key: target.key,
    name,
    subtitle: target.appTag ?? null,
    pct: null,
    valueText,
    barLeft: null,
    variant: "default",
    tone,
    usable: Boolean(primary?.emphasis) && !primary?.warn,
    resetText: null,
    subline: null,
    tiers: buildQuotaTierLines(quota, texts, now, primary),
    meta,
    note: quota.note,
    tooltip: `${name} · ${valueText}`,
  };
}

function buildAgyCapsuleItem(
  group: AgyGroup,
  tierView: TierView,
  texts: PanelTexts | null,
  now: number,
  staleError: string | null,
): CapsuleItem {
  const fiveHourTier = group.tiers.find((t) => isAgyFiveHour(t.name));
  const weeklyTier = pickWorstWeeklyTier(group.tiers);
  const fiveHourLabel = texts?.tierFiveHour ?? "5h";
  const weeklyLabel = texts?.tierWeekly ?? "7d";

  if (tierView === "dual" && fiveHourTier && weeklyTier) {
    const fiveLeft = clampPct(100 - fiveHourTier.utilization);
    const weekLeft = clampPct(100 - weeklyTier.utilization);
    const bottleneck = pickBottleneck(
      { left: fiveLeft, resetsAt: fiveHourTier.resetsAt, tier: fiveHourTier },
      { left: weekLeft, resetsAt: weeklyTier.resetsAt, tier: weeklyTier },
    );
    const resetText =
      bottleneck.resetsAt && texts
        ? formatResetWhen(bottleneck.resetsAt, now, texts)
        : null;
    return {
      key: group.key,
      name: group.name,
      pct: bottleneck.left,
      valueText: `${bottleneck.left}%`,
      barLeft: bottleneck.left,
      variant: "default",
      tone: quotaTone(bottleneck.left),
      usable: bottleneck.left > 0,
      resetText,
      subline: `5h ${fiveLeft}% · 7d ${weekLeft}%`,
      tiers: buildAgyTierLines(group.tiers, texts, now, bottleneck.tier.name),
      meta: null,
      note: staleError ? `⚠ ${staleError}` : null,
      isError: Boolean(staleError),
      tooltip: `${group.name} · ${fiveHourLabel} ${fiveLeft}% · ${weeklyLabel} ${weekLeft}%`,
    };
  }

  const focused =
    tierView === "five_hour"
      ? (fiveHourTier ?? null)
      : tierView === "weekly"
        ? (weeklyTier ?? null)
        : null;
  const chosen = focused ?? pickAgyPrimary(group.tiers);
  const pct = clampPct(100 - chosen.utilization);
  const variant: QuotaBarVariant =
    tierView === "weekly" && weeklyTier ? "weekly" : "default";
  const tierTag = isAgyFiveHour(chosen.name)
    ? fiveHourLabel
    : isAgyWeekly(chosen.name)
      ? weeklyLabel
      : chosen.name;
  const resetText =
    chosen.resetsAt && texts
      ? formatResetWhen(chosen.resetsAt, now, texts)
      : null;

  return {
    key: group.key,
    name: group.name,
    pct,
    valueText: `${pct}%`,
    barLeft: pct,
    variant,
    tone: quotaTone(pct),
    usable: pct > 0,
    resetText,
    subline: null,
    tiers: buildAgyTierLines(group.tiers, texts, now, chosen.name),
    meta: null,
    note: staleError ? `⚠ ${staleError}` : null,
    isError: Boolean(staleError),
    tooltip: `${group.name} · ${tierTag} ${pct}%`,
  };
}

function sliceVisibleDots(
  items: CapsuleItem[],
  activeIndex: number,
): CapsuleItem[] {
  if (items.length <= CAPSULE_MAX_VISIBLE_DOTS) return items;
  const half = Math.floor(CAPSULE_MAX_VISIBLE_DOTS / 2);
  const maxStart = items.length - CAPSULE_MAX_VISIBLE_DOTS;
  const start = Math.max(0, Math.min(maxStart, activeIndex - half));
  return items.slice(start, start + CAPSULE_MAX_VISIBLE_DOTS);
}

function computeCapsuleSummary(
  quotaTargets: QuotaTarget[],
  agyGroups: AgyGroup[],
  tierView: TierView,
  selectedKey: string | null,
  texts: PanelTexts | null,
  now: number,
  agyError: string | null,
): CapsuleSummary {
  // 严格保持与卡片行 1:1 相同的顺序，避免刷新时圆点位置跳动
  const items: CapsuleItem[] = [
    ...quotaTargets.map((target) =>
      buildQuotaCapsuleItem(target, tierView, texts, now),
    ),
    ...agyGroups.map((group) =>
      buildAgyCapsuleItem(group, tierView, texts, now, agyError),
    ),
  ];

  let activeIndex =
    selectedKey != null
      ? items.findIndex((item) => item.key === selectedKey)
      : -1;
  if (activeIndex < 0) {
    // 默认选卡片顺序中第一个仍有余量的模型；若全部耗尽（全 0%）再回退第 1 项
    const firstUsableIndex = items.findIndex((item) => item.usable);
    activeIndex =
      firstUsableIndex >= 0 ? firstUsableIndex : items.length > 0 ? 0 : -1;
  }

  const activeItem = activeIndex >= 0 ? items[activeIndex] : null;
  const visibleDots = sliceVisibleDots(items, Math.max(0, activeIndex));
  const header = texts?.quotaWidget ?? "Usage widget";
  const tooltip =
    items.length > 0
      ? items
          .map((item) =>
            item.key === activeItem?.key
              ? `▸ ${item.tooltip}`
              : `  ${item.tooltip}`,
          )
          .join("\n")
      : header;

  return {
    items,
    visibleDots,
    activeItem,
    activeIndex,
    tooltip,
  };
}

function EdgeCapsule({
  edge,
  summary,
  opacity,
  isHovered,
  isRefreshing,
  locked,
  undockReady,
  texts,
  onMouseEnter,
  onMouseLeave,
  onCapsuleHoverStart,
  onDotHoverStart,
  onHoverEnd,
  onSelectTarget,
  onPeek,
  onContextMenu,
}: {
  edge: DockEdge;
  summary: CapsuleSummary;
  opacity: WidgetOpacity;
  isHovered: boolean;
  isRefreshing: boolean;
  locked: boolean;
  undockReady: boolean;
  texts: PanelTexts | null;
  onMouseEnter: () => void;
  onMouseLeave: () => void;
  onCapsuleHoverStart: () => void;
  onDotHoverStart: (item: CapsuleItem, el: HTMLElement) => void;
  onHoverEnd: () => void;
  onSelectTarget: (key: string) => void;
  onPeek: () => void;
  onContextMenu: (event: MouseEvent<HTMLDivElement>) => void;
}) {
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const lastWheelAtRef = useRef<number>(0);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  const handleMouseDown = (event: MouseEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    const targetEl = event.target as HTMLElement | null;
    if (targetEl?.closest(".qw-capsule-dot-btn")) return;
    event.preventDefault();
    onHoverEnd();
    dragCleanupRef.current?.();
    const startX = event.clientX;
    const startY = event.clientY;
    let startedDrag = false;

    const cleanup = () => {
      window.removeEventListener("mousemove", handleMove);
      window.removeEventListener("mouseup", handleUp);
      window.removeEventListener("blur", cleanup);
      dragCleanupRef.current = null;
    };

    const handleMove = (moveEvent: globalThis.MouseEvent) => {
      if (startedDrag || locked) return;
      if (
        Math.hypot(moveEvent.clientX - startX, moveEvent.clientY - startY) >=
        CAPSULE_DRAG_THRESHOLD
      ) {
        startedDrag = true;
        cleanup();
        const win = getCurrentWindow();
        if (typeof win.startDragging === "function") {
          void win.startDragging().catch(() => {});
        }
      }
    };

    const handleUp = () => {
      const wasDragged = startedDrag;
      cleanup();
      if (!wasDragged) {
        onPeek();
      }
    };

    window.addEventListener("mousemove", handleMove);
    window.addEventListener("mouseup", handleUp);
    window.addEventListener("blur", cleanup);
    dragCleanupRef.current = cleanup;
  };

  const handleWheel = (event: WheelEvent<HTMLDivElement>) => {
    if (summary.items.length <= 1) return;
    const delta =
      Math.abs(event.deltaY) >= Math.abs(event.deltaX)
        ? event.deltaY
        : event.deltaX;
    if (delta === 0) return;
    event.preventDefault();
    const now = performance.now();
    if (now - lastWheelAtRef.current < CAPSULE_WHEEL_THROTTLE_MS) return;
    lastWheelAtRef.current = now;
    const step = delta > 0 ? 1 : -1;
    const base = summary.activeIndex >= 0 ? summary.activeIndex : 0;
    const nextIndex =
      (base + step + summary.items.length) % summary.items.length;
    onSelectTarget(summary.items[nextIndex].key);
  };

  const active = summary.activeItem;
  const pct = active?.pct ?? null;
  const tone: CapsuleTone = active?.tone ?? "neutral";
  const variant: QuotaBarVariant = active?.variant ?? "default";
  const barLeft = active?.barLeft ?? null;
  const isVertical = edge === "left" || edge === "right";
  const fillScale =
    barLeft != null ? (barLeft > 0 ? Math.max(barLeft, 6) / 100 : 0) : 0;
  const label = active
    ? `${active.name}: ${active.valueText}`
    : (texts?.quotaWidget ?? "Usage widget");

  return (
    <div
      className="qw-capsule"
      role="button"
      tabIndex={0}
      aria-label={label}
      data-edge={edge}
      data-tone={tone}
      data-variant={variant}
      data-opacity={opacity}
      data-active={isHovered}
      data-undock-ready={undockReady ? "true" : undefined}
      data-locked={locked ? "true" : undefined}
      data-refreshing={isRefreshing ? "true" : undefined}
      onMouseEnter={() => {
        onMouseEnter();
        onCapsuleHoverStart();
      }}
      onMouseLeave={() => {
        onMouseLeave();
        onHoverEnd();
      }}
      onMouseDown={handleMouseDown}
      onWheel={handleWheel}
      onContextMenu={(event) => {
        onHoverEnd();
        onContextMenu(event);
      }}
      onKeyDown={(event) => {
        if (
          (event.target as HTMLElement | null)?.closest(".qw-capsule-dot-btn")
        ) {
          return;
        }
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          onHoverEnd();
          onPeek();
        }
      }}
    >
      <div className="qw-capsule-body">
        {summary.visibleDots.length > 1 && (
          <div
            className="qw-capsule-dots"
            role="group"
            aria-label={texts?.quotaWidget ?? "Usage widget"}
          >
            {summary.visibleDots.map((dot) => {
              const isSelected = dot.key === active?.key;
              return (
                <button
                  key={dot.key}
                  type="button"
                  className="qw-capsule-dot-btn"
                  aria-label={dot.tooltip}
                  aria-pressed={isSelected}
                  data-selected={isSelected ? "true" : undefined}
                  onMouseEnter={(e) => {
                    e.stopPropagation();
                    onDotHoverStart(dot, e.currentTarget);
                  }}
                  onMouseLeave={(e) => {
                    e.stopPropagation();
                    const nextTarget = e.relatedTarget;
                    const capsuleEl = e.currentTarget.closest(".qw-capsule");
                    if (
                      nextTarget instanceof Node &&
                      capsuleEl?.contains(nextTarget)
                    ) {
                      onCapsuleHoverStart();
                    } else {
                      onHoverEnd();
                    }
                  }}
                  onMouseDown={(e) => e.stopPropagation()}
                  onClick={(e) => {
                    e.stopPropagation();
                    onSelectTarget(dot.key);
                  }}
                >
                  <span
                    className="qw-capsule-dot"
                    data-tone={dot.tone}
                    data-variant={dot.variant}
                    data-selected={isSelected ? "true" : undefined}
                  />
                </button>
              );
            })}
          </div>
        )}
        {barLeft != null && (
          <div
            className="qw-capsule-meter"
            aria-hidden="true"
            data-tone={tone}
            data-variant={variant}
          >
            <span
              className="qw-capsule-meter-fill"
              data-tone={tone}
              data-variant={variant}
              style={{
                transform: isVertical
                  ? `scaleY(${fillScale})`
                  : `scaleX(${fillScale})`,
              }}
            />
          </div>
        )}
        <span
          className={cx(
            "qw-capsule-pct",
            pct != null
              ? pctToneClass(pct)
              : tone === "danger"
                ? "qw-danger"
                : tone === "balance"
                  ? "qw-balance"
                  : undefined,
          )}
          data-tone={tone}
          data-variant={variant}
        >
          {active ? active.valueText : "—"}
        </span>
      </div>
    </div>
  );
}

function ChevronIcon() {
  return (
    <svg
      className="qw-chevron"
      viewBox="0 0 10 10"
      width="8"
      height="8"
      fill="none"
      aria-hidden="true"
    >
      <path
        d="M3.25 2.25 6.5 5 3.25 7.75"
        stroke="currentColor"
        strokeWidth="1.35"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function QuotaRow({
  target,
  tierView,
  texts,
  now,
  expanded,
  draggable,
  onRowClick,
  onRowHoverStart,
  onRowHoverEnd,
}: {
  target: QuotaTarget;
  tierView: TierView;
  texts: PanelTexts;
  now: number;
  expanded: boolean;
  draggable: boolean;
  onRowClick: (event: MouseEvent<HTMLDivElement>) => void;
  onRowHoverStart: (el: HTMLElement) => void;
  onRowHoverEnd: () => void;
}) {
  const dragAttr = draggable ? "" : undefined;
  const quota = target.quota;
  const fiveHourLine = quota.lines.find(
    (line) => line.tier === "five_hour" && line.left != null,
  );
  const weeklyLine = quota.lines.find(
    (line) => line.tier === "weekly" && line.left != null,
  );

  // 根据底部视图模式决定展示双轨、仅 5 小时、还是仅每周
  const dual =
    tierView === "dual" && fiveHourLine && weeklyLine
      ? {
          fiveHour: {
            left: clampPct(fiveHourLine.left!),
            resetsAt: fiveHourLine.resetsAt,
            line: fiveHourLine,
          },
          weekly: {
            left: clampPct(weeklyLine.left!),
            resetsAt: weeklyLine.resetsAt,
            line: weeklyLine,
          },
        }
      : null;

  const focusedLine =
    tierView === "five_hour"
      ? (fiveHourLine ?? null)
      : tierView === "weekly"
        ? (weeklyLine ?? null)
        : null;
  const missingFocusedTier =
    (tierView === "five_hour" && !fiveHourLine) ||
    (tierView === "weekly" && !weeklyLine);

  const primary = dual ? null : (focusedLine ?? primaryLine(quota.lines));
  const limitingDual = dual ? pickBottleneck(dual.fiveHour, dual.weekly) : null;
  const pct = limitingDual
    ? limitingDual.left
    : primary?.left != null
      ? clampPct(primary.left)
      : null;

  const resetSource = limitingDual ? limitingDual.line : primary;
  const reset =
    resetSource?.resetsAt != null
      ? formatResetWhen(resetSource.resetsAt, now, texts)
      : null;

  // 缺失聚焦档位时标出实际数据来源（5h / 7d），避免单档行在另一视图中被误读
  const sourceBadge =
    missingFocusedTier && primary?.tier === "five_hour"
      ? { text: "5h", title: texts.tierFiveHour }
      : missingFocusedTier && primary?.tier === "weekly"
        ? { text: "7d", title: texts.tierWeekly }
        : null;

  // 余额型 / 套餐过期等没有百分比的行：展示具体金额或状态文案，而非空白 "—"
  const nonPercentText =
    pct == null ? (primary?.emphasis ?? primary?.text ?? null) : null;
  const isBalance = pct == null && Boolean(primary?.emphasis);
  const isNonPercentWarn = pct == null && Boolean(primary?.warn);
  const barVariant = tierView === "weekly" && weeklyLine ? "weekly" : "default";

  return (
    <div
      className={cx("qw-row", missingFocusedTier && "qw-row-dim")}
      data-expanded={expanded}
      data-missing-tier={missingFocusedTier ? "true" : undefined}
      data-tauri-drag-region={dragAttr}
      onClick={onRowClick}
      onMouseEnter={(event) => {
        if (!expanded) onRowHoverStart(event.currentTarget);
      }}
      onMouseLeave={onRowHoverEnd}
    >
      <div className="qw-row-head" data-tauri-drag-region={dragAttr}>
        {target.attention && (
          <span className="qw-attention" data-tauri-drag-region={dragAttr} />
        )}
        <span className="qw-app-name" data-tauri-drag-region={dragAttr}>
          <span className="qw-name-text" data-tauri-drag-region={dragAttr}>
            {target.name}
          </span>
          {target.appTag && (
            <span className="qw-app-tag" data-tauri-drag-region={dragAttr}>
              {target.appTag}
            </span>
          )}
          <ChevronIcon />
        </span>
        {reset && (
          <span className="qw-reset" data-tauri-drag-region={dragAttr}>
            {reset}
          </span>
        )}
        {sourceBadge && (
          <span
            className="qw-tier-badge"
            aria-label={sourceBadge.title}
            data-tauri-drag-region={dragAttr}
          >
            {sourceBadge.text}
          </span>
        )}
        <span
          className={cx(
            pct != null ? "qw-pct" : "qw-value",
            pct != null
              ? pctToneClass(pct)
              : isNonPercentWarn
                ? "qw-danger"
                : isBalance
                  ? "qw-balance"
                  : undefined,
          )}
          data-tauri-drag-region={dragAttr}
        >
          {pct != null ? `${pct}%` : (nonPercentText ?? "—")}
        </span>
      </div>
      {dual || pct != null ? (
        <QuotaBar
          left={dual?.fiveHour.left ?? pct ?? 0}
          label={dual ? texts.tierFiveHour : lineLabel(primary, texts)}
          weekly={
            dual
              ? { left: dual.weekly.left, label: texts.tierWeekly }
              : undefined
          }
          variant={barVariant}
          draggable={draggable}
        />
      ) : quota.note ? (
        <div className="qw-note" data-tauri-drag-region={dragAttr}>
          {quota.note}
        </div>
      ) : null}
      <div
        className="qw-detail-wrap"
        data-expanded={expanded}
        aria-hidden={!expanded}
        data-tauri-drag-region={dragAttr}
      >
        <div className="qw-detail-inner" data-tauri-drag-region={dragAttr}>
          {expanded && (
            <div className="qw-detail" data-tauri-drag-region={dragAttr}>
              {quota.lines.map((line, idx) => {
                if (line.left != null) {
                  const linePct = clampPct(line.left);
                  const lineReset = line.resetsAt
                    ? formatResetIn(line.resetsAt, now, texts)
                    : null;
                  return (
                    <div
                      key={`${line.tier ?? "line"}-${idx}`}
                      className="qw-detail-row"
                      data-tauri-drag-region={dragAttr}
                    >
                      <span
                        className="qw-detail-label"
                        data-tauri-drag-region={dragAttr}
                      >
                        {lineLabel(line, texts)}
                      </span>
                      {lineReset && (
                        <span
                          className="qw-detail-reset"
                          data-tauri-drag-region={dragAttr}
                        >
                          {lineReset}
                        </span>
                      )}
                      <span
                        className={cx("qw-detail-val", pctToneClass(linePct))}
                        data-tauri-drag-region={dragAttr}
                      >
                        {linePct}%
                      </span>
                    </div>
                  );
                }
                if (line.emphasis) {
                  const prefix =
                    line.text.replace(line.emphasis, "").trim() || line.text;
                  return (
                    <div
                      key={`bal-${idx}`}
                      className="qw-detail-row"
                      data-tauri-drag-region={dragAttr}
                    >
                      <span
                        className="qw-detail-label"
                        data-tauri-drag-region={dragAttr}
                      >
                        {prefix}
                      </span>
                      <span
                        className="qw-detail-val qw-balance"
                        data-tauri-drag-region={dragAttr}
                      >
                        {line.emphasis}
                      </span>
                    </div>
                  );
                }
                return (
                  <div
                    key={`txt-${idx}`}
                    className="qw-detail-row"
                    data-tauri-drag-region={dragAttr}
                  >
                    <span
                      className={cx(
                        "qw-detail-label",
                        line.warn && "qw-danger",
                      )}
                      data-tauri-drag-region={dragAttr}
                    >
                      {line.text}
                    </span>
                  </div>
                );
              })}
              {quota.resetCredits != null && (
                <div
                  className="qw-detail-meta"
                  data-tauri-drag-region={dragAttr}
                >
                  {texts.resetCredits.replace(
                    "{count}",
                    String(quota.resetCredits),
                  )}
                </div>
              )}
              {quota.note && (
                <div
                  className="qw-detail-note"
                  data-tauri-drag-region={dragAttr}
                >
                  {quota.note}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

/** Antigravity 的主行：某一档用尽时优先显示（多档 0% 取更晚重置者）；否则 5 小时那档。 */
function pickAgyPrimary(tiers: AgyQuotaTier[]): AgyQuotaTier {
  const exhausted = tiers.filter((t) => clampPct(100 - t.utilization) === 0);
  if (exhausted.length > 0) {
    return exhausted.reduce((worst, cur) => {
      const tw = worst.resetsAt ? Date.parse(worst.resetsAt) : Number.NaN;
      const tc = cur.resetsAt ? Date.parse(cur.resetsAt) : Number.NaN;
      if (Number.isFinite(tc) && (!Number.isFinite(tw) || tc > tw)) {
        return cur;
      }
      return worst;
    });
  }
  return tiers.find((t) => isAgyFiveHour(t.name)) ?? tiers[0];
}

/** Antigravity 行：托盘额度管线不含 AGY，数据由悬浮窗自己问（见 `quota_widget_agy_quota`）。 */
function AgyRow({
  name,
  allTiers,
  tierView,
  staleError,
  texts,
  now,
  expanded,
  draggable,
  onRowClick,
  onRowHoverStart,
  onRowHoverEnd,
}: {
  name: string;
  allTiers: AgyQuotaTier[];
  tierView: TierView;
  staleError: string | null;
  texts: PanelTexts;
  now: number;
  expanded: boolean;
  draggable: boolean;
  onRowClick: (event: MouseEvent<HTMLDivElement>) => void;
  onRowHoverStart: (el: HTMLElement) => void;
  onRowHoverEnd: () => void;
}) {
  const dragAttr = draggable ? "" : undefined;
  const fiveHourTier = allTiers.find((t) => isAgyFiveHour(t.name));
  const weeklyTier = pickWorstWeeklyTier(allTiers);
  const dual =
    tierView === "dual" && fiveHourTier && weeklyTier
      ? {
          fiveHour: {
            left: clampPct(100 - fiveHourTier.utilization),
            resetsAt: fiveHourTier.resetsAt,
            tier: fiveHourTier,
          },
          weekly: {
            left: clampPct(100 - weeklyTier.utilization),
            resetsAt: weeklyTier.resetsAt,
            tier: weeklyTier,
          },
        }
      : null;

  const focusedTier =
    tierView === "five_hour"
      ? (fiveHourTier ?? null)
      : tierView === "weekly"
        ? (weeklyTier ?? null)
        : null;
  const missingFocusedTier =
    (tierView === "five_hour" && !fiveHourTier) ||
    (tierView === "weekly" && !weeklyTier);

  const bottleneckTier = dual
    ? pickBottleneck(dual.fiveHour, dual.weekly).tier
    : (focusedTier ?? pickAgyPrimary(allTiers));
  const left = clampPct(100 - bottleneckTier.utilization);
  const reset = bottleneckTier.resetsAt
    ? formatResetWhen(bottleneckTier.resetsAt, now, texts)
    : null;
  const barVariant = tierView === "weekly" && weeklyTier ? "weekly" : "default";

  const sourceBadge =
    missingFocusedTier && isAgyFiveHour(bottleneckTier.name)
      ? { text: "5h", title: texts.tierFiveHour }
      : missingFocusedTier && isAgyWeekly(bottleneckTier.name)
        ? { text: "7d", title: texts.tierWeekly }
        : null;

  return (
    <div
      className={cx("qw-row", missingFocusedTier && "qw-row-dim")}
      data-expanded={expanded}
      data-missing-tier={missingFocusedTier ? "true" : undefined}
      data-tauri-drag-region={dragAttr}
      onClick={onRowClick}
      onMouseEnter={(event) => {
        if (!expanded) onRowHoverStart(event.currentTarget);
      }}
      onMouseLeave={onRowHoverEnd}
    >
      <div className="qw-row-head" data-tauri-drag-region={dragAttr}>
        {staleError && (
          <span className="qw-attention" data-tauri-drag-region={dragAttr} />
        )}
        <span className="qw-app-name" data-tauri-drag-region={dragAttr}>
          <span className="qw-name-text" data-tauri-drag-region={dragAttr}>
            {name}
          </span>
          <ChevronIcon />
        </span>
        {reset && (
          <span className="qw-reset" data-tauri-drag-region={dragAttr}>
            {reset}
          </span>
        )}
        {sourceBadge && (
          <span
            className="qw-tier-badge"
            aria-label={sourceBadge.title}
            data-tauri-drag-region={dragAttr}
          >
            {sourceBadge.text}
          </span>
        )}
        <span
          className={cx("qw-pct", pctToneClass(left))}
          data-tauri-drag-region={dragAttr}
        >
          {left}%
        </span>
      </div>
      <QuotaBar
        left={dual?.fiveHour.left ?? left}
        label={
          dual ? texts.tierFiveHour : agyTierLabel(bottleneckTier.name, texts)
        }
        weekly={
          dual ? { left: dual.weekly.left, label: texts.tierWeekly } : undefined
        }
        variant={barVariant}
        draggable={draggable}
      />
      <div
        className="qw-detail-wrap"
        data-expanded={expanded}
        aria-hidden={!expanded}
        data-tauri-drag-region={dragAttr}
      >
        <div className="qw-detail-inner" data-tauri-drag-region={dragAttr}>
          {expanded && (
            <div className="qw-detail" data-tauri-drag-region={dragAttr}>
              {allTiers.map((tier) => {
                const tLeft = clampPct(100 - tier.utilization);
                const tReset = tier.resetsAt
                  ? formatResetIn(tier.resetsAt, now, texts)
                  : null;
                return (
                  <div
                    key={tier.name}
                    className="qw-detail-row"
                    data-tauri-drag-region={dragAttr}
                  >
                    <span
                      className="qw-detail-label"
                      data-tauri-drag-region={dragAttr}
                    >
                      {agyTierLabel(tier.name, texts)}
                    </span>
                    {tReset && (
                      <span
                        className="qw-detail-reset"
                        data-tauri-drag-region={dragAttr}
                      >
                        {tReset}
                      </span>
                    )}
                    <span
                      className={cx("qw-detail-val", pctToneClass(tLeft))}
                      data-tauri-drag-region={dragAttr}
                    >
                      {tLeft}%
                    </span>
                  </div>
                );
              })}
              {staleError && (
                <div
                  className="qw-detail-note qw-detail-error"
                  data-tauri-drag-region={dragAttr}
                >
                  ⚠ {staleError}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

/** 托盘面板格式化后的 Antigravity 官方分档短名 → 悬浮窗原始分档名。 */
const AGY_SHORT_LABEL_TO_TIER: Record<string, string> = {
  "Gemini 5h": "agy_gemini_five_hour",
  "Gemini 7d": "agy_gemini_weekly",
  "Claude 5h": "agy_third_party_five_hour",
  "Claude 7d": "agy_third_party_weekly",
  "Argon 7d": "agy_gemini_argon_weekly",
};

/** 这份托盘额度是不是 Antigravity 官方多模型分档（悬浮窗由 `AgyRow` 按 Claude / Gemini 拆行展示）。 */
function isAgyOfficialQuota(quota: PanelQuota): boolean {
  return (
    quota.lines.length > 0 &&
    quota.lines.every(
      (line) =>
        line.shortLabel != null && line.shortLabel in AGY_SHORT_LABEL_TO_TIER,
    )
  );
}

/** `agyQuota()` 尚未回包时，直接用 `tray_panel_state` 里缓存的 AGY 官方分档先画出双轨行，避免冷启动闪烁。 */
function agyTiersFromPanelQuota(
  quota: PanelQuota | null | undefined,
): AgyQuotaTier[] | null {
  if (!quota || !isAgyOfficialQuota(quota)) return null;
  const tiers: AgyQuotaTier[] = [];
  for (const line of quota.lines) {
    if (line.left == null || !line.shortLabel) continue;
    const name = AGY_SHORT_LABEL_TO_TIER[line.shortLabel];
    if (!name) continue;
    tiers.push({
      name,
      utilization: Math.max(0, Math.min(100, 100 - line.left)),
      resetsAt: line.resetsAt,
    });
  }
  return tiers.length > 0 ? tiers : null;
}

/** 汇集所有可见的额度目标：当前在用的 + 其它有额度缓存的；多应用重名时补应用标签。 */
function collectQuotaTargets(
  apps: PanelApp[],
  hasDedicatedAgyRow: boolean,
): QuotaTarget[] {
  const raw: Array<QuotaTarget & { appLabel: string }> = [];
  const seenKeys = new Set<string>();

  for (const app of apps) {
    const isAgyApp = app.app === "agy";
    // 1. 在用供应商的额度（AGY 官方分档交给下方 `AgyRow` 拆成 Claude / Gemini 双轨行，避免重复）
    if (app.quota && (app.quota.lines.length > 0 || app.quota.note)) {
      const skipAgyOfficial =
        isAgyApp &&
        (isAgyOfficialQuota(app.quota) ||
          (app.quota.lines.length === 0 && hasDedicatedAgyRow));
      if (!skipAgyOfficial) {
        const key = `${app.app}:current`;
        seenKeys.add(key);
        raw.push({
          key,
          name: app.current ?? app.name,
          appLabel: app.name,
          quota: app.quota,
          attention: Boolean(app.attention),
        });
      }
    }

    // 2. 子面板里其它有额度缓存的供应商
    for (const row of app.rows) {
      if (row.kind === "provider" && row.provider?.quota && !row.checked) {
        const q = row.provider.quota;
        if (isAgyApp && isAgyOfficialQuota(q)) continue;
        if (q.lines.length > 0 || q.note) {
          const key = `${app.app}:${row.id}`;
          if (!seenKeys.has(key)) {
            seenKeys.add(key);
            raw.push({
              key,
              name: row.provider.name,
              appLabel: app.name,
              quota: q,
              attention: false,
            });
          }
        }
      }
    }
  }

  // 多个不同应用出现同名供应商（如都有 "Official" / "官方"）时追加应用简称区分
  const appsByName = new Map<string, Set<string>>();
  for (const item of raw) {
    const norm = item.name.trim().toLowerCase();
    let set = appsByName.get(norm);
    if (!set) {
      set = new Set();
      appsByName.set(norm, set);
    }
    set.add(item.appLabel);
  }

  return raw.map(({ appLabel, ...target }) => {
    const colliding =
      (appsByName.get(target.name.trim().toLowerCase())?.size ?? 0) > 1;
    return colliding && target.name !== appLabel
      ? { ...target, appTag: appLabel }
      : target;
  });
}

function Skeleton() {
  return (
    <div className="qw-skeleton">
      <div className="qw-skel qw-skel-md" />
      <div className="qw-skel qw-skel-lg" />
      <div className="qw-skel qw-skel-sm" />
    </div>
  );
}

export function QuotaWidget() {
  const dark = useWidgetTheme();
  const rootRef = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<TrayPanelState | null>(null);
  // 文案随 `bootstrap` / `ready` 首帧下发，并由 `CHANGED_EVENT` / `VISIBILITY_EVENT` 实时同步语言切换
  const [texts, setTexts] = useState<PanelTexts | null>(null);
  const [agyTiers, setAgyTiers] = useState<AgyQuotaTier[] | null>(null);
  const [agyNotFound, setAgyNotFound] = useState(false);
  const [agyError, setAgyError] = useState<string | null>(null);
  const [todayUsage, setTodayUsage] = useState<WidgetTodayUsage | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [isHovered, setIsHovered] = useState(false);
  const [isVisible, setIsVisible] = useState(true);
  const [menuOpen, setMenuOpen] = useState(false);
  const [tierView, setTierView] = useState<TierView>(readSavedTierView);
  const [locked, setLocked] = useState<boolean>(readSavedLocked);
  const [alwaysOnTop, setAlwaysOnTop] = useState<boolean>(readSavedAlwaysOnTop);
  const [dockState, setDockState] = useState<WidgetDock | null>(readSavedDock);
  const [widgetMode, setWidgetMode] = useState<WidgetMode>(() =>
    readSavedDock() ? "docked" : "floating",
  );
  const [dockHint, setDockHint] = useState<WidgetDockHint>({
    previewEdge: null,
    undockReady: false,
  });
  const [capsuleTargetKey, setCapsuleTargetKey] = useState<string | null>(
    readSavedCapsuleTarget,
  );
  const [opacity, setOpacity] = useState<WidgetOpacity>(readSavedOpacity);
  const [expandedKeys, setExpandedKeys] = useState<Set<string>>(
    () => new Set(),
  );
  const [refreshCount, setRefreshCount] = useState(0);
  const [lastUpdatedAt, setLastUpdatedAt] = useState<number | null>(null);
  const [revealFallback, setRevealFallback] = useState(false);

  const lastDownRef = useRef<{ at: number; x: number; y: number } | null>(null);
  const downPosRef = useRef<{ x: number; y: number } | null>(null);
  const suppressClickRef = useRef(false);
  const pendingExpandTimerRef = useRef<number | undefined>(undefined);
  const pendingMenuOnPeekRef = useRef(false);
  const widgetModeRef = useRef<WidgetMode>(widgetMode);
  const menuOpenRef = useRef(menuOpen);
  const lastAgyFetchRef = useRef<number>(0);
  const refreshInFlightRef = useRef<Promise<void> | null>(null);
  const agyInFlightRef = useRef<Promise<void> | null>(null);
  const revealedRef = useRef(false);
  const revealFallbackTimerRef = useRef<number | undefined>(undefined);
  const suppressSaveUntilRef = useRef<number>(0);
  const mountedRef = useRef(true);
  const tipTimerRef = useRef<number | undefined>(undefined);
  const tipOpenRef = useRef(false);
  const tipSourceRef = useRef<
    | { type: "capsule" }
    | { type: "dot"; key: string }
    | { type: "row"; key: string }
    | { type: "today" }
    | { type: "status" }
    | null
  >(null);
  const lastDayKeyRef = useRef<string>(new Date().toDateString());
  const lastCapsuleTipJsonRef = useRef<string>("");

  widgetModeRef.current = widgetMode;
  menuOpenRef.current = menuOpen;

  const isRefreshing = refreshCount > 0;
  const dragAttr = locked ? undefined : "";

  const clearTipTimer = useCallback(() => {
    if (tipTimerRef.current !== undefined) {
      window.clearTimeout(tipTimerRef.current);
      tipTimerRef.current = undefined;
    }
  }, []);

  const hideTip = useCallback(() => {
    clearTipTimer();
    const wasOpen = tipOpenRef.current;
    tipOpenRef.current = false;
    tipSourceRef.current = null;
    lastCapsuleTipJsonRef.current = "";
    if (wasOpen) {
      void quotaWidgetApi.tipHide?.()?.catch(() => {});
    }
  }, [clearTipTimer]);

  const scheduleTip = useCallback(
    (
      source: NonNullable<typeof tipSourceRef.current>,
      payload: WidgetTipPayload,
      anchor?: TipAnchor | null,
      placement: TipPlacement = "auto",
    ) => {
      clearTipTimer();
      if (menuOpenRef.current) return;
      tipSourceRef.current = source;
      if (source.type !== "capsule") {
        lastCapsuleTipJsonRef.current = "";
      }
      const delay = tipOpenRef.current ? 0 : TIP_SHOW_DELAY_MS;
      const show = () => {
        tipTimerRef.current = undefined;
        if (!mountedRef.current || menuOpenRef.current) return;
        tipOpenRef.current = true;
        if (source.type === "capsule") {
          lastCapsuleTipJsonRef.current = JSON.stringify(payload);
        }
        void quotaWidgetApi
          .tipShow?.(payload, anchor ?? null, placement)
          ?.catch(() => {});
      };
      if (delay === 0) {
        show();
      } else {
        tipTimerRef.current = window.setTimeout(show, delay);
      }
    },
    [clearTipTimer],
  );

  const clearPendingExpand = useCallback(() => {
    if (pendingExpandTimerRef.current !== undefined) {
      window.clearTimeout(pendingExpandTimerRef.current);
      pendingExpandTimerRef.current = undefined;
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      clearPendingExpand();
      hideTip();
    };
  }, [clearPendingExpand, hideTip]);

  const selectTierView = useCallback((next: TierView) => {
    saveTierView(next);
    setTierView(next);
  }, []);

  const toggleTierView = useCallback((target: "five_hour" | "weekly") => {
    setTierView((prev) => {
      const next: TierView = prev === target ? "dual" : target;
      saveTierView(next);
      return next;
    });
  }, []);

  const toggleLocked = useCallback(() => {
    setLocked((prev) => {
      const next = !prev;
      saveLocked(next);
      void quotaWidgetApi.setLocked?.(next).catch(() => {});
      return next;
    });
  }, []);

  const toggleAlwaysOnTop = useCallback(() => {
    setAlwaysOnTop((prev) => {
      const next = !prev;
      saveAlwaysOnTop(next);
      void quotaWidgetApi.setAlwaysOnTop?.(next).catch(() => {});
      return next;
    });
  }, []);

  const handleDockToEdge = useCallback(
    (edge?: DockEdge) => {
      hideTip();
      setMenuOpen(false);
      suppressSaveUntilRef.current = Date.now() + RESET_SAVE_SUPPRESS_MS;
      void quotaWidgetApi.dock?.(edge).catch(() => {});
    },
    [hideTip],
  );

  const handleUndock = useCallback(() => {
    hideTip();
    setMenuOpen(false);
    suppressSaveUntilRef.current = Date.now() + RESET_SAVE_SUPPRESS_MS;
    void quotaWidgetApi.undock?.().catch(() => {});
  }, [hideTip]);

  const handleCapsulePeek = useCallback(() => {
    hideTip();
    suppressSaveUntilRef.current = Date.now() + RESET_SAVE_SUPPRESS_MS;
    void quotaWidgetApi.peek?.().catch(() => {});
  }, [hideTip]);

  const handleCapsuleContextMenu = useCallback(
    (event: MouseEvent<HTMLDivElement>) => {
      event.preventDefault();
      hideTip();
      if (!texts) return;
      pendingMenuOnPeekRef.current = true;
      suppressSaveUntilRef.current = Date.now() + RESET_SAVE_SUPPRESS_MS;
      void quotaWidgetApi.peek?.().catch(() => {
        pendingMenuOnPeekRef.current = false;
      });
    },
    [hideTip, texts],
  );

  const handleCollapsePeek = useCallback(
    (force = true) => {
      hideTip();
      setMenuOpen(false);
      suppressSaveUntilRef.current = Date.now() + RESET_SAVE_SUPPRESS_MS;
      void quotaWidgetApi.collapsePeek?.(force).catch(() => {});
    },
    [hideTip],
  );

  const selectOpacity = useCallback((next: WidgetOpacity) => {
    saveOpacity(next);
    setOpacity(next);
  }, []);

  const selectCapsuleTarget = useCallback((key: string) => {
    saveCapsuleTarget(key);
    setCapsuleTargetKey(key);
  }, []);

  const toggleRowExpanded = useCallback((key: string) => {
    setExpandedKeys((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }, []);

  const readTodayUsage = useCallback(async () => {
    if (typeof quotaWidgetApi.todayUsage !== "function") return;
    try {
      const next = await quotaWidgetApi.todayUsage();
      if (mountedRef.current && next) {
        setTodayUsage(next);
      }
    } catch {
      // 今日用量查询失败不影响额度主展示
    }
  }, []);

  const readState = useCallback(async () => {
    const next = await quotaWidgetApi.state();
    if (mountedRef.current) {
      setState(next);
      setLastUpdatedAt(Date.now());
    }
  }, []);

  const refreshAndReadState = useCallback(() => {
    if (refreshInFlightRef.current) return refreshInFlightRef.current;
    if (mountedRef.current) setRefreshCount((count) => count + 1);
    const promise = (async () => {
      try {
        // 刷新只是把缓存焐热：失败也要照常展示已有缓存，不能因此整块空白。
        await quotaWidgetApi.refresh().catch(() => {});
        await Promise.all([readState(), readTodayUsage()]);
      } finally {
        refreshInFlightRef.current = null;
        if (mountedRef.current) {
          setRefreshCount((count) => Math.max(0, count - 1));
        }
      }
    })();
    refreshInFlightRef.current = promise;
    return promise;
  }, [readState, readTodayUsage]);

  const fetchAgyQuota = useCallback((force = false) => {
    if (agyInFlightRef.current) return agyInFlightRef.current;
    lastAgyFetchRef.current = Date.now();
    if (mountedRef.current) setRefreshCount((count) => count + 1);
    const promise = (async () => {
      try {
        const quota = await quotaWidgetApi.agyQuota(force);
        if (!mountedRef.current) return;
        if (quota.success && quota.tiers.length > 0) {
          setAgyTiers(quota.tiers);
          setAgyNotFound(false);
          setAgyError(null);
          setLastUpdatedAt(Date.now());
        } else if (quota.credentialStatus === "not_found") {
          // 未安装 / 未登录 / 在设置中隐藏了 Antigravity：静默不显示，不弹报错占位
          setAgyTiers(null);
          setAgyNotFound(true);
          setAgyError(null);
        } else {
          // 真实查询失败：保留上次成功拿到的数据（不因网络抖动抹掉），仅记录错误提示
          setAgyNotFound(false);
          setAgyError(quota.error ?? "Antigravity: quota unavailable");
        }
      } catch (error) {
        if (!mountedRef.current) return;
        setAgyError(String(error));
      } finally {
        agyInFlightRef.current = null;
        if (mountedRef.current) {
          setRefreshCount((count) => Math.max(0, count - 1));
        }
      }
    })();
    agyInFlightRef.current = promise;
    return promise;
  }, []);

  // 失焦或按下 Esc 时收起 hover 态、自定义 Tip 与右键菜单，若处于贴边预览则自动折回胶囊
  useEffect(() => {
    const onBlur = () => {
      setIsHovered(false);
      setMenuOpen(false);
      hideTip();
      clearPendingExpand();
      downPosRef.current = null;
      if (widgetModeRef.current === "peeking") {
        void quotaWidgetApi.collapsePeek?.(false).catch(() => {});
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      hideTip();
      if (menuOpenRef.current) {
        setMenuOpen(false);
      } else if (widgetModeRef.current === "peeking") {
        void quotaWidgetApi.collapsePeek?.(true).catch(() => {});
      }
    };
    window.addEventListener("blur", onBlur);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [clearPendingExpand, hideTip]);

  // 双击打开主窗口：要求间隔与位移同时满足阈值，避免快速连续微调拖动误触发
  const onCardMouseDown = (event: MouseEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    hideTip();
    const targetEl = event.target as HTMLElement | null;
    if (targetEl?.closest(".qw-menu, .qw-legend, button")) return;
    if (menuOpen) {
      setMenuOpen(false);
      clearPendingExpand();
      suppressClickRef.current = true;
      return;
    }
    downPosRef.current = { x: event.clientX, y: event.clientY };
    const at = performance.now();
    const prev = lastDownRef.current;
    if (
      prev !== null &&
      at - prev.at < DBLCLICK_MS &&
      Math.hypot(event.clientX - prev.x, event.clientY - prev.y) <=
        DBLCLICK_MAX_MOVE
    ) {
      clearPendingExpand();
      suppressClickRef.current = true;
      lastDownRef.current = null;
      void quotaWidgetApi.showMain().catch(() => {});
    } else {
      suppressClickRef.current = false;
      lastDownRef.current = { at, x: event.clientX, y: event.clientY };
    }
  };

  const handleRowClick = useCallback(
    (key: string, event: MouseEvent<HTMLDivElement>) => {
      const targetEl = event.target as HTMLElement | null;
      if (targetEl?.closest(".qw-menu, .qw-legend, button")) return;
      if (suppressClickRef.current) {
        suppressClickRef.current = false;
        downPosRef.current = null;
        return;
      }
      const down = downPosRef.current;
      downPosRef.current = null;
      if (
        down &&
        Math.hypot(event.clientX - down.x, event.clientY - down.y) >
          DBLCLICK_MAX_MOVE
      ) {
        return;
      }
      clearPendingExpand();
      pendingExpandTimerRef.current = window.setTimeout(() => {
        pendingExpandTimerRef.current = undefined;
        hideTip();
        toggleRowExpanded(key);
      }, EXPAND_CLICK_DELAY_MS);
    },
    [clearPendingExpand, hideTip, toggleRowExpanded],
  );

  // 冷启动预热：先 bootstrap 拿玻璃模式与文案（不显窗），与 state 并行拉取，
  // 等真实 DOM 渲染完成后在 useLayoutEffect 里一次性 ready 显窗，零高度跳变；
  // 若 state 慢或旧后端无 bootstrap，150ms 后自动兜底显窗。
  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(() => {
      if (!cancelled && !revealedRef.current) {
        setRevealFallback(true);
      }
    }, REVEAL_FALLBACK_MS);
    revealFallbackTimerRef.current = timer;

    const bootstrapFn = quotaWidgetApi.bootstrap;
    if (typeof bootstrapFn !== "function") {
      setRevealFallback(true);
    } else {
      bootstrapFn()
        .then((info) => {
          if (cancelled || !info) return;
          document.documentElement.dataset.glass = info.glass;
          document.documentElement.dataset.platform = info.platform;
          setTexts((prev) => prev ?? info.texts);
        })
        .catch(() => {
          if (!cancelled && !revealedRef.current) {
            setRevealFallback(true);
          }
        });
    }

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, []);

  useEffect(() => {
    let active = true;
    void quotaWidgetApi
      .appearance(dark)
      .then((info) => {
        if (active) document.documentElement.dataset.glass = info.glass;
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [dark]);

  // 拖动后记住自由悬浮位置（物理像素；贴边态坐标由 MODE_CHANGED_EVENT 独立持久化）
  useEffect(() => {
    let timer: number | undefined;
    const unlisten = getCurrentWindow().onMoved(({ payload }) => {
      if (Date.now() < suppressSaveUntilRef.current) return;
      if (widgetModeRef.current !== "floating") return;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        if (Date.now() < suppressSaveUntilRef.current) return;
        if (widgetModeRef.current !== "floating") return;
        savePosition(payload.x, payload.y);
      }, SAVE_DEBOUNCE);
    });
    return () => {
      window.clearTimeout(timer);
      void unlisten.then((fn) => fn());
    };
  }, []);

  // 订阅后端变更、新用量写入、可见性、拖拽吸附提示与贴边形态切换事件
  useEffect(() => {
    let todayTimer: number | undefined;
    const unlistenChanged = listen<PanelTexts>(
      WIDGET_CHANGED_EVENT,
      ({ payload }) => {
        if (!mountedRef.current) return;
        if (payload) setTexts(payload);
        void readState().catch(() => {});
        void readTodayUsage();
      },
    );
    const unlistenUsage = listen<unknown>(USAGE_LOG_RECORDED_EVENT, () => {
      if (!mountedRef.current) return;
      window.clearTimeout(todayTimer);
      todayTimer = window.setTimeout(() => {
        if (mountedRef.current) {
          void readTodayUsage();
        }
      }, TODAY_USAGE_DEBOUNCE_MS);
    });
    const unlistenVisibility = listen<WidgetVisibility>(
      WIDGET_VISIBILITY_EVENT,
      ({ payload }) => {
        if (!mountedRef.current || !payload) return;
        setTexts(payload.texts);
        setIsVisible(payload.visible);
        if (!payload.visible) {
          setMenuOpen(false);
          setIsHovered(false);
          hideTip();
          setDockHint({ previewEdge: null, undockReady: false });
          pendingMenuOnPeekRef.current = false;
          clearPendingExpand();
        } else {
          setNow(Date.now());
          void readTodayUsage();
          if (Date.now() - lastAgyFetchRef.current >= AGY_RESUME_STALE_MS) {
            void fetchAgyQuota();
          }
        }
      },
    );
    const unlistenDockHint = listen<WidgetDockHint>(
      WIDGET_DOCK_HINT_EVENT,
      ({ payload }) => {
        if (!mountedRef.current || !payload) return;
        setDockHint(payload);
      },
    );
    const unlistenModeChanged = listen<WidgetModeChanged>(
      WIDGET_MODE_CHANGED_EVENT,
      ({ payload }) => {
        if (!mountedRef.current || !payload) return;
        hideTip();
        suppressSaveUntilRef.current = Date.now() + RESET_SAVE_SUPPRESS_MS;
        setDockHint({ previewEdge: null, undockReady: false });
        setWidgetMode(payload.mode);
        setDockState(payload.dock ?? null);
        if (payload.mode === "docked") {
          setMenuOpen(false);
          setIsHovered(false);
          pendingMenuOnPeekRef.current = false;
          clearPendingExpand();
          if (payload.dock) saveDock(payload.dock);
        } else if (payload.mode === "peeking") {
          if (payload.dock) saveDock(payload.dock);
          if (pendingMenuOnPeekRef.current) {
            pendingMenuOnPeekRef.current = false;
            setMenuOpen(true);
          }
        } else {
          pendingMenuOnPeekRef.current = false;
          clearSavedDock();
          if (payload.position) {
            savePosition(payload.position.x, payload.position.y);
          }
        }
      },
    );
    const unlistenTipHidden = listen<unknown>(WIDGET_TIP_HIDDEN_EVENT, () => {
      if (!mountedRef.current) return;
      clearTipTimer();
      tipOpenRef.current = false;
      tipSourceRef.current = null;
      lastCapsuleTipJsonRef.current = "";
      setIsHovered(false);
    });
    return () => {
      window.clearTimeout(todayTimer);
      void unlistenChanged.then((fn) => fn());
      void unlistenUsage.then((fn) => fn());
      void unlistenVisibility.then((fn) => fn());
      void unlistenDockHint.then((fn) => fn());
      void unlistenModeChanged.then((fn) => fn());
      void unlistenTipHidden.then((fn) => fn());
    };
  }, [
    clearPendingExpand,
    clearTipTimer,
    fetchAgyQuota,
    hideTip,
    readState,
    readTodayUsage,
  ]);

  // 主额度与今日用量：先秒读本地缓存立刻出画面，再后台刷新写缓存后更新；隐藏期间暂停轮询
  useEffect(() => {
    if (!isVisible) return;
    void readTodayUsage();
    void readState()
      .catch(() => {})
      .finally(() => {
        if (mountedRef.current) {
          void refreshAndReadState().catch(() => {});
        }
      });
    const timer = window.setInterval(
      () => void refreshAndReadState().catch(() => {}),
      REFRESH_INTERVAL,
    );
    return () => {
      window.clearInterval(timer);
    };
  }, [isVisible, readState, readTodayUsage, refreshAndReadState]);

  // 重置倒计时本地跳字与跨零点刷新今日用量，隐藏时暂停
  useEffect(() => {
    if (!isVisible) return;
    const timer = window.setInterval(() => {
      const ts = Date.now();
      setNow(ts);
      const dayKey = new Date(ts).toDateString();
      if (dayKey !== lastDayKeyRef.current) {
        lastDayKeyRef.current = dayKey;
        void readTodayUsage();
      }
    }, CLOCK_TICK);
    return () => window.clearInterval(timer);
  }, [isVisible, readTodayUsage]);

  // Antigravity 额度：隐藏时暂停轮询
  useEffect(() => {
    if (!isVisible) return;
    if (lastAgyFetchRef.current === 0) {
      void fetchAgyQuota();
    }
    const timer = window.setInterval(
      () => void fetchAgyQuota(),
      AGY_REFRESH_INTERVAL,
    );
    return () => {
      window.clearInterval(timer);
    };
  }, [isVisible, fetchAgyQuota]);

  // 卡片尺寸变了窗口跟着改（胶囊态由后端按固定尺寸控制，不回传卡片高度）
  const reportLayout = useCallback(() => {
    if (!revealedRef.current || widgetModeRef.current === "docked") return;
    const el = rootRef.current;
    if (!el) return;
    const { width, height } = measureElement(el);
    void quotaWidgetApi.layout(width, height).catch(() => {});
  }, []);

  // 首次内容渲染完成（或 150ms 兜底超时）直接量真实 DOM 后一次性 ready 显窗，
  // 之后内容变化再走 layout。
  const hasContent = Boolean(state && texts);
  useLayoutEffect(() => {
    if (!revealedRef.current) {
      if (!hasContent && !revealFallback) return;
      revealedRef.current = true;
      if (revealFallbackTimerRef.current !== undefined) {
        window.clearTimeout(revealFallbackTimerRef.current);
        revealFallbackTimerRef.current = undefined;
      }
      const isInitialDocked = widgetModeRef.current === "docked";
      const measured = isInitialDocked
        ? { width: DEFAULT_CARD_WIDTH, height: DEFAULT_CARD_HEIGHT }
        : measureElement(rootRef.current);
      const savedDock = readSavedDock();
      const savedAlwaysOnTop = readSavedAlwaysOnTop();
      const savedLocked = readSavedLocked();
      const hasCustomOptions =
        !savedAlwaysOnTop || savedLocked || savedDock !== null;
      const readyPromise = hasCustomOptions
        ? quotaWidgetApi.ready(
            readSavedPosition(),
            measured.width,
            measured.height,
            {
              alwaysOnTop: savedAlwaysOnTop,
              locked: savedLocked,
              dock: savedDock,
            },
          )
        : quotaWidgetApi.ready(
            readSavedPosition(),
            measured.width,
            measured.height,
          );
      void readyPromise
        .then((info) => {
          if (!mountedRef.current || !info) return;
          document.documentElement.dataset.glass = info.glass;
          document.documentElement.dataset.platform = info.platform;
          setTexts((prev) => prev ?? info.texts);
          if (info.mode) {
            setWidgetMode(info.mode);
            if (info.mode === "floating") {
              setDockState(null);
              clearSavedDock();
            } else if (info.dock) {
              setDockState(info.dock);
              saveDock(info.dock);
            }
          }
        })
        .catch(() => {});
      return;
    }
    if (hasContent && widgetMode !== "docked") reportLayout();
  }, [
    hasContent,
    revealFallback,
    menuOpen,
    tierView,
    expandedKeys,
    locked,
    alwaysOnTop,
    widgetMode,
    reportLayout,
  ]);

  useEffect(() => {
    if (widgetMode === "docked") return;
    const el = rootRef.current;
    if (!el) return;
    let timer: number | undefined;
    const observer = new ResizeObserver(() => {
      if (!revealedRef.current || widgetModeRef.current === "docked") return;
      window.clearTimeout(timer);
      timer = window.setTimeout(reportLayout, REPORT_DEBOUNCE);
    });
    observer.observe(el);
    return () => {
      observer.disconnect();
      window.clearTimeout(timer);
    };
  }, [reportLayout, widgetMode]);

  const agyPanelApp = state?.apps.find((app) => app.app === "agy");
  const effectiveAgyTiers =
    agyTiers ??
    (agyNotFound ? null : agyTiersFromPanelQuota(agyPanelApp?.quota));
  const agyGroups = splitAgyGroups(effectiveAgyTiers);
  const hasAgy = agyGroups.length > 0;
  const showStandaloneAgyError = !hasAgy && Boolean(agyError);
  const quotaTargets = collectQuotaTargets(
    state?.apps ?? [],
    hasAgy || showStandaloneAgyError,
  );
  const isEmpty =
    quotaTargets.length === 0 && !hasAgy && !showStandaloneAgyError;
  const hasAnyDual =
    quotaTargets.some((target) => hasDualQuota(target.quota)) ||
    hasDualAgy(effectiveAgyTiers);
  const effectiveView: TierView = hasAnyDual ? tierView : "dual";

  const totalRowCount =
    quotaTargets.length + agyGroups.length + (showStandaloneAgyError ? 1 : 0);
  const isPeeking = widgetMode === "peeking";
  const showFooter = hasAnyDual || locked || !alwaysOnTop || isPeeking;
  const statusTooltip = texts
    ? formatUpdatedStatus(isRefreshing, lastUpdatedAt, now, texts)
    : undefined;
  const menuTopOffset = menuOpen
    ? `${(rootRef.current?.scrollTop ?? 0) + 5}px`
    : undefined;

  const todayTipBlock = useMemo(
    () => buildTodayTipBlock(todayUsage, texts),
    [todayUsage, texts],
  );

  // 卡片内容尺寸（含今日用量条异步到货）变化后立即回报布局，避免等 ResizeObserver 80ms 去抖。
  useLayoutEffect(() => {
    if (!revealedRef.current || !hasContent || widgetMode === "docked") return;
    reportLayout();
  }, [todayTipBlock, hasContent, widgetMode, reportLayout]);

  const capsuleSummary = useMemo(
    () =>
      computeCapsuleSummary(
        quotaTargets,
        agyGroups,
        effectiveView,
        capsuleTargetKey,
        texts,
        now,
        agyError,
      ),
    [
      quotaTargets,
      agyGroups,
      effectiveView,
      capsuleTargetKey,
      texts,
      now,
      agyError,
    ],
  );

  const buildCapsuleTipPayload = useCallback((): WidgetTipPayload => {
    if (capsuleSummary.items.length === 0 && !todayTipBlock) {
      return {
        kind: "status",
        dark,
        title: texts?.quotaWidget ?? "Usage widget",
      };
    }
    return {
      kind: "capsule",
      dark,
      today: todayTipBlock,
      overviewRows: capsuleSummary.items.map((item) => ({
        key: item.key,
        name: item.name,
        active: item.key === capsuleSummary.activeItem?.key,
        pct: item.pct,
        valueText: item.valueText,
        resetText: item.resetText,
        tone: item.tone,
        variant: item.variant,
        subline: item.subline,
      })),
    };
  }, [capsuleSummary, dark, texts, todayTipBlock]);

  const buildItemDetailTipPayload = useCallback(
    (kind: "dot" | "row", item: CapsuleItem): WidgetTipPayload => {
      return {
        kind,
        dark,
        title: item.name,
        subtitle: item.subtitle ?? null,
        primaryText: item.valueText,
        primaryTone: item.tone,
        tiers: item.tiers,
        meta: item.meta,
        note: item.note,
        isError: item.isError,
        today: todayTipBlock,
      };
    },
    [dark, todayTipBlock],
  );

  // 滚轮切换追踪项或数据刷新时，若自定义胶囊 Tip 已打开且光标仍在悬停则实时原地更新内容
  useEffect(() => {
    if (
      widgetMode === "docked" &&
      isHovered &&
      tipOpenRef.current &&
      tipSourceRef.current?.type === "capsule"
    ) {
      const payload = buildCapsuleTipPayload();
      const serialized = JSON.stringify(payload);
      if (serialized === lastCapsuleTipJsonRef.current) return;
      lastCapsuleTipJsonRef.current = serialized;
      void quotaWidgetApi.tipShow?.(payload, null, "auto")?.catch(() => {});
    }
  }, [buildCapsuleTipPayload, isHovered, widgetMode]);

  if (widgetMode === "docked" && dockState) {
    return (
      <EdgeCapsule
        edge={dockState.edge}
        summary={capsuleSummary}
        opacity={opacity}
        isHovered={isHovered}
        isRefreshing={isRefreshing}
        locked={locked}
        undockReady={dockHint.undockReady}
        texts={texts}
        onMouseEnter={() => setIsHovered(true)}
        onMouseLeave={() => setIsHovered(false)}
        onCapsuleHoverStart={() => {
          scheduleTip(
            { type: "capsule" },
            buildCapsuleTipPayload(),
            null,
            "auto",
          );
        }}
        onDotHoverStart={(dot, el) => {
          scheduleTip(
            { type: "dot", key: dot.key },
            buildItemDetailTipPayload("dot", dot),
            anchorFromElement(el),
            "auto",
          );
        }}
        onHoverEnd={hideTip}
        onSelectTarget={selectCapsuleTarget}
        onPeek={handleCapsulePeek}
        onContextMenu={handleCapsuleContextMenu}
      />
    );
  }

  const alwaysOnTopLabel = texts?.alwaysOnTop ?? "Always on top";
  const dockActionLabel = isPeeking
    ? (texts?.undockWidget ?? "Expand widget")
    : (texts?.dockToEdge ?? "Snap to edge");
  const collapseToEdgeLabel = texts?.collapseToEdge ?? "Collapse to edge";
  const itemByKey = new Map(
    capsuleSummary.items.map((item) => [item.key, item]),
  );

  return (
    <div
      ref={rootRef}
      className="qw-card"
      data-tauri-drag-region={dragAttr}
      data-active={isHovered}
      data-opacity={opacity}
      data-locked={locked ? "true" : undefined}
      data-mode={widgetMode}
      data-dock-edge={isPeeking && dockState ? dockState.edge : undefined}
      data-dock-preview={dockHint.previewEdge ?? undefined}
      data-menu-pad={menuOpen && totalRowCount <= 2 ? "true" : undefined}
      onMouseEnter={() => setIsHovered(true)}
      onMouseLeave={() => {
        setIsHovered(false);
        hideTip();
      }}
      onMouseDown={onCardMouseDown}
      onContextMenu={(event) => {
        event.preventDefault();
        hideTip();
        clearPendingExpand();
        if (texts) setMenuOpen((prev) => !prev);
      }}
    >
      {!state || !texts ? (
        <Skeleton />
      ) : (
        <>
          {!showFooter && isRefreshing && (
            <span
              className="qw-status-dot qw-status-dot-busy qw-status-corner"
              aria-label={statusTooltip}
              data-refreshing="true"
              onMouseEnter={(event) => {
                if (!statusTooltip) return;
                scheduleTip(
                  { type: "status" },
                  { kind: "status", dark, title: statusTooltip },
                  anchorFromElement(event.currentTarget),
                  "auto",
                );
              }}
              onMouseLeave={hideTip}
            />
          )}
          {isEmpty ? (
            <div className="qw-empty" data-tauri-drag-region={dragAttr}>
              {texts.noMatch}
            </div>
          ) : (
            <>
              {quotaTargets.map((target) => {
                const detailItem = itemByKey.get(target.key);
                return (
                  <QuotaRow
                    key={target.key}
                    target={target}
                    tierView={effectiveView}
                    texts={texts}
                    now={now}
                    expanded={expandedKeys.has(target.key)}
                    draggable={!locked}
                    onRowClick={(event) => handleRowClick(target.key, event)}
                    onRowHoverStart={(el) => {
                      if (!detailItem) return;
                      scheduleTip(
                        { type: "row", key: target.key },
                        buildItemDetailTipPayload("row", detailItem),
                        anchorFromElement(el),
                        "auto",
                      );
                    }}
                    onRowHoverEnd={hideTip}
                  />
                );
              })}
              {agyGroups.map((group) => {
                const detailItem = itemByKey.get(group.key);
                return (
                  <AgyRow
                    key={group.key}
                    name={group.name}
                    allTiers={group.tiers}
                    tierView={effectiveView}
                    staleError={agyError}
                    texts={texts}
                    now={now}
                    expanded={expandedKeys.has(group.key)}
                    draggable={!locked}
                    onRowClick={(event) => handleRowClick(group.key, event)}
                    onRowHoverStart={(el) => {
                      if (!detailItem) return;
                      scheduleTip(
                        { type: "row", key: group.key },
                        buildItemDetailTipPayload("row", detailItem),
                        anchorFromElement(el),
                        "auto",
                      );
                    }}
                    onRowHoverEnd={hideTip}
                  />
                );
              })}
              {showStandaloneAgyError && agyError && (
                <div
                  className="qw-note"
                  data-tauri-drag-region={dragAttr}
                  onMouseEnter={(event) => {
                    scheduleTip(
                      { type: "status" },
                      {
                        kind: "status",
                        dark,
                        title: `Antigravity · ${agyError}`,
                      },
                      anchorFromElement(event.currentTarget),
                      "auto",
                    );
                  }}
                  onMouseLeave={hideTip}
                >
                  Antigravity · {agyError}
                </div>
              )}
            </>
          )}
          {todayTipBlock && (
            <div
              className="qw-today-bar"
              data-tauri-drag-region={dragAttr}
              onMouseEnter={(event) => {
                scheduleTip(
                  { type: "today" },
                  { kind: "today", dark, today: todayTipBlock },
                  anchorFromElement(event.currentTarget),
                  "auto",
                );
              }}
              onMouseLeave={hideTip}
            >
              <span
                className="qw-today-label"
                data-tauri-drag-region={dragAttr}
              >
                {todayTipBlock.label}
              </span>
              <span
                className="qw-today-metrics"
                data-tauri-drag-region={dragAttr}
              >
                <span
                  className="qw-today-tokens"
                  data-tauri-drag-region={dragAttr}
                >
                  {todayTipBlock.tokensText}
                </span>
                {todayTipBlock.requestsText && (
                  <span
                    className="qw-today-meta"
                    data-tauri-drag-region={dragAttr}
                  >
                    · {todayTipBlock.requestsText}
                  </span>
                )}
                {todayTipBlock.costText && (
                  <span
                    className="qw-today-meta"
                    data-tauri-drag-region={dragAttr}
                  >
                    · {todayTipBlock.costText}
                  </span>
                )}
              </span>
            </div>
          )}
          {showFooter && (
            <div className="qw-legend" data-mode={effectiveView}>
              <div className="qw-footer-meta">
                <span
                  className={cx(
                    "qw-status-dot",
                    isRefreshing && "qw-status-dot-busy",
                  )}
                  aria-label={statusTooltip}
                  data-refreshing={isRefreshing}
                  onMouseEnter={(event) => {
                    if (!statusTooltip) return;
                    scheduleTip(
                      { type: "status" },
                      { kind: "status", dark, title: statusTooltip },
                      anchorFromElement(event.currentTarget),
                      "auto",
                    );
                  }}
                  onMouseLeave={hideTip}
                />
                {locked && (
                  <button
                    type="button"
                    className="qw-lock-btn"
                    title={texts.unlockPosition}
                    aria-label={texts.unlockPosition}
                    onClick={toggleLocked}
                  >
                    <LockIcon />
                  </button>
                )}
                {!alwaysOnTop && (
                  <button
                    type="button"
                    className="qw-lock-btn qw-pin-btn"
                    title={alwaysOnTopLabel}
                    aria-label={alwaysOnTopLabel}
                    onClick={toggleAlwaysOnTop}
                  >
                    <PinOffIcon />
                  </button>
                )}
                {isPeeking && dockState && (
                  <button
                    type="button"
                    className="qw-lock-btn qw-collapse-btn"
                    title={collapseToEdgeLabel}
                    aria-label={collapseToEdgeLabel}
                    onClick={() => handleCollapsePeek(true)}
                  >
                    <EdgeCollapseIcon edge={dockState.edge} />
                  </button>
                )}
              </div>
              {hasAnyDual && (
                <div className="qw-tier-switch" role="group">
                  <button
                    type="button"
                    className="qw-tier-btn"
                    title={`${texts.tierDual} (${texts.tierFiveHour} + ${texts.tierWeekly})`}
                    aria-pressed={effectiveView === "dual"}
                    data-selected={effectiveView === "dual"}
                    onClick={() => selectTierView("dual")}
                  >
                    <span>{texts.tierDual}</span>
                  </button>
                  <button
                    type="button"
                    className="qw-tier-btn"
                    title={texts.tierFiveHour}
                    aria-pressed={effectiveView === "five_hour"}
                    data-selected={effectiveView === "five_hour"}
                    data-muted={effectiveView === "weekly"}
                    onClick={() => toggleTierView("five_hour")}
                  >
                    <i className="qw-key-fill" aria-hidden="true" />
                    <span>{texts.tierFiveHour}</span>
                  </button>
                  <button
                    type="button"
                    className="qw-tier-btn"
                    title={texts.tierWeekly}
                    aria-pressed={effectiveView === "weekly"}
                    data-selected={effectiveView === "weekly"}
                    data-muted={effectiveView === "five_hour"}
                    onClick={() => toggleTierView("weekly")}
                  >
                    <i className="qw-key-marker" aria-hidden="true" />
                    <span>{texts.tierWeekly}</span>
                  </button>
                </div>
              )}
            </div>
          )}
          {menuOpen && (
            <div
              className="qw-menu"
              role="menu"
              style={menuTopOffset ? { top: menuTopOffset } : undefined}
            >
              <button
                type="button"
                role="menuitem"
                className="qw-menu-item"
                onClick={() => {
                  setMenuOpen(false);
                  void refreshAndReadState().catch(() => {});
                  void fetchAgyQuota(true);
                }}
              >
                {texts.refresh}
              </button>
              <div className="qw-menu-opacity" role="group">
                {(
                  [
                    { value: "light", label: texts.opacityLight },
                    { value: "balanced", label: texts.opacityBalanced },
                    { value: "solid", label: texts.opacitySolid },
                  ] as const
                ).map((preset) => (
                  <button
                    key={preset.value}
                    type="button"
                    className="qw-opacity-pill"
                    aria-pressed={opacity === preset.value}
                    data-selected={opacity === preset.value}
                    onClick={() => selectOpacity(preset.value)}
                  >
                    {preset.label}
                  </button>
                ))}
              </div>
              <button
                type="button"
                role="menuitemcheckbox"
                aria-checked={alwaysOnTop}
                className="qw-menu-item qw-menu-check-item"
                onClick={() => {
                  toggleAlwaysOnTop();
                  setMenuOpen(false);
                }}
              >
                <span>{alwaysOnTopLabel}</span>
                {alwaysOnTop && <CheckIcon />}
              </button>
              <button
                type="button"
                role="menuitem"
                className="qw-menu-item"
                onClick={() => {
                  if (isPeeking) {
                    handleUndock();
                  } else {
                    handleDockToEdge();
                  }
                }}
              >
                {dockActionLabel}
              </button>
              <button
                type="button"
                role="menuitem"
                className="qw-menu-item"
                onClick={() => {
                  toggleLocked();
                  setMenuOpen(false);
                }}
              >
                {locked ? texts.unlockPosition : texts.lockPosition}
              </button>
              <button
                type="button"
                role="menuitem"
                className="qw-menu-item"
                onClick={() => {
                  setMenuOpen(false);
                  clearSavedPosition();
                  clearSavedDock();
                  setWidgetMode("floating");
                  setDockState(null);
                  suppressSaveUntilRef.current =
                    Date.now() + RESET_SAVE_SUPPRESS_MS;
                  const { width, height } = measureElement(rootRef.current);
                  void quotaWidgetApi
                    .resetPosition(width, height)
                    .catch(() => {});
                }}
              >
                {texts.resetPosition}
              </button>
              <div className="qw-menu-sep" role="separator" />
              <button
                type="button"
                role="menuitem"
                className="qw-menu-item"
                onClick={() => {
                  setMenuOpen(false);
                  void quotaWidgetApi.showMain().catch(() => {});
                }}
              >
                {texts.openMain}
              </button>
              <button
                type="button"
                role="menuitem"
                className="qw-menu-item qw-menu-danger"
                onClick={() => {
                  setMenuOpen(false);
                  void quotaWidgetApi.hide().catch(() => {});
                }}
              >
                {texts.hideWidget}
              </button>
            </div>
          )}
        </>
      )}
    </div>
  );
}
