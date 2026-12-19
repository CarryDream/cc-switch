export interface WidgetTodayUsage {
  realTotalTokens: number;
  totalRequests: number;
  totalCost: string;
  totalInputTokens: number;
  totalOutputTokens: number;
  totalCacheReadTokens: number;
  totalCacheCreationTokens: number;
}

export interface TipAnchor {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type TipPlacement = "auto" | "below" | "left" | "right";

export type TipTone =
  | "high"
  | "mid"
  | "low"
  | "warn"
  | "danger"
  | "balance"
  | "neutral";

export interface TipTierLine {
  label: string;
  pct: number | null;
  valueText: string;
  resetText: string | null;
  tone: TipTone;
  variant?: "default" | "weekly";
  isBottleneck?: boolean;
}

export interface TipOverviewRow {
  key: string;
  name: string;
  active: boolean;
  pct: number | null;
  valueText: string;
  resetText: string | null;
  tone: TipTone;
  variant?: "default" | "weekly";
  subline: string | null;
}

export interface TipTodayBlock {
  label: string;
  tokensText: string;
  requestsText: string | null;
  costText: string | null;
  breakdown?: Array<{ label: string; value: string }>;
}

export interface WidgetTipPayload {
  kind: "capsule" | "dot" | "row" | "today" | "status";
  dark: boolean;
  title?: string;
  subtitle?: string | null;
  primaryText?: string | null;
  primaryTone?: TipTone;
  today?: TipTodayBlock | null;
  overviewRows?: TipOverviewRow[];
  tiers?: TipTierLine[];
  meta?: string | null;
  note?: string | null;
  isError?: boolean;
}

export interface TipRenderPacket {
  seq: number;
  payload: WidgetTipPayload;
}
