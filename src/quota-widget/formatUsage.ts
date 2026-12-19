function formatCompactScaled(value: number): string {
  if (value >= 100) return value.toFixed(0);
  if (value >= 10) return value.toFixed(1).replace(/\.0$/, "");
  return value.toFixed(2).replace(/\.?0+$/, "");
}

/** 将 Token 数量格式化为悬浮窗紧凑读数（如 `12.8M`、`45.2K`、`640`）。 */
export function formatWidgetTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return "0";
  if (tokens >= 1_000_000_000) {
    return `${formatCompactScaled(tokens / 1_000_000_000)}B`;
  }
  if (tokens >= 1_000_000) {
    return `${formatCompactScaled(tokens / 1_000_000)}M`;
  }
  if (tokens >= 1_000) {
    return `${formatCompactScaled(tokens / 1_000)}K`;
  }
  return String(Math.round(tokens));
}

/** 将美元金额字符串格式化为悬浮窗辅读数；无效或 `<= 0` 时返回 null。 */
export function formatWidgetCost(
  costStr: string | null | undefined,
): string | null {
  if (!costStr) return null;
  const value = Number.parseFloat(costStr);
  if (!Number.isFinite(value) || value <= 0) return null;
  if (value < 0.01) return "<$0.01";
  if (value < 100) return `$${value.toFixed(2)}`;
  return `$${value.toFixed(1)}`;
}
