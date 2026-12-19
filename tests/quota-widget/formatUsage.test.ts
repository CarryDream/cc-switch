import { describe, expect, it } from "vitest";
import {
  formatWidgetCost,
  formatWidgetTokens,
} from "@/quota-widget/formatUsage";

describe("formatWidgetTokens", () => {
  it("formats zero, raw, K, M, and B token counts compactly", () => {
    expect(formatWidgetTokens(0)).toBe("0");
    expect(formatWidgetTokens(-5)).toBe("0");
    expect(formatWidgetTokens(Number.NaN)).toBe("0");
    expect(formatWidgetTokens(640)).toBe("640");
    expect(formatWidgetTokens(1_500)).toBe("1.5K");
    expect(formatWidgetTokens(45_200)).toBe("45.2K");
    expect(formatWidgetTokens(1_250_000)).toBe("1.25M");
    expect(formatWidgetTokens(12_840_000)).toBe("12.8M");
    expect(formatWidgetTokens(248_000_000)).toBe("248M");
    expect(formatWidgetTokens(1_540_000_000)).toBe("1.54B");
  });
});

describe("formatWidgetCost", () => {
  it("formats positive USD costs and omits empty, zero, or invalid values", () => {
    expect(formatWidgetCost(null)).toBeNull();
    expect(formatWidgetCost(undefined)).toBeNull();
    expect(formatWidgetCost("0")).toBeNull();
    expect(formatWidgetCost("0.00")).toBeNull();
    expect(formatWidgetCost("abc")).toBeNull();
    expect(formatWidgetCost("0.003")).toBe("<$0.01");
    expect(formatWidgetCost("3.42")).toBe("$3.42");
    expect(formatWidgetCost("128.46")).toBe("$128.5");
  });
});
