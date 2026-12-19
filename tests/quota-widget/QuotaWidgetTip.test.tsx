import { act, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { QuotaWidgetTip } from "@/quota-widget/QuotaWidgetTip";
import {
  WIDGET_TIP_DATA_EVENT,
  quotaWidgetApi,
  type TipRenderPacket,
} from "@/quota-widget/api";

const eventHandlers = new Map<string, (event: { payload: unknown }) => void>();

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, cb: (event: { payload: unknown }) => void) => {
    eventHandlers.set(event, cb);
    return Promise.resolve(() => {
      eventHandlers.delete(event);
    });
  }),
}));

vi.mock("@/quota-widget/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/quota-widget/api")>()),
  quotaWidgetApi: {
    tipBootstrap: vi.fn(),
    tipLayout: vi.fn(),
  },
}));

beforeEach(() => {
  eventHandlers.clear();
  document.documentElement.classList.remove("dark");
  delete document.documentElement.dataset.window;
  vi.clearAllMocks();
  vi.mocked(quotaWidgetApi.tipBootstrap).mockResolvedValue(null);
  vi.mocked(quotaWidgetApi.tipLayout).mockResolvedValue(undefined);
});

describe("QuotaWidgetTip", () => {
  it("renders capsule overview with today tokens, syncs dark class, and reports measured layout", async () => {
    const packet: TipRenderPacket = {
      seq: 2,
      payload: {
        kind: "capsule",
        dark: true,
        today: {
          label: "今日",
          tokensText: "12.8M",
          requestsText: "148 次",
          costText: "$3.42",
        },
        overviewRows: [
          {
            key: "codex:current",
            name: "Codex Pro",
            active: true,
            pct: 22,
            valueText: "22%",
            resetText: "3天",
            tone: "low",
            variant: "default",
            subline: "5h 100% · 7d 22%",
          },
        ],
      },
    };
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockReturnValue({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: 268,
        bottom: 112,
        width: 268,
        height: 112,
        toJSON: () => ({}),
      });
    vi.mocked(quotaWidgetApi.tipBootstrap).mockResolvedValue(packet);

    render(<QuotaWidgetTip />);

    expect(await screen.findByText("12.8M")).toBeVisible();
    expect(screen.getByText("148 次")).toBeVisible();
    expect(screen.getByText("$3.42")).toBeVisible();
    expect(screen.getByText("Codex Pro")).toBeVisible();
    expect(screen.getByText("5h 100% · 7d 22%")).toBeVisible();
    expect(document.documentElement.dataset.window).toBe("tip");
    expect(document.documentElement.classList.contains("dark")).toBe(true);
    await waitFor(() => {
      expect(quotaWidgetApi.tipLayout).toHaveBeenCalledWith(2, 268, 112);
    });
    rectSpy.mockRestore();
  });

  it("switches to row/dot details, today breakdown, and status tip via event stream", async () => {
    render(<QuotaWidgetTip />);
    await waitFor(() => {
      expect(eventHandlers.has(WIDGET_TIP_DATA_EVENT)).toBe(true);
    });
    const emit = eventHandlers.get(WIDGET_TIP_DATA_EVENT)!;

    act(() => {
      emit({
        payload: {
          seq: 3,
          payload: {
            kind: "dot",
            dark: false,
            title: "Antigravity (Claude)",
            primaryText: "22%",
            primaryTone: "low",
            tiers: [
              {
                label: "5 小时",
                pct: 100,
                valueText: "100%",
                resetText: "4小时后重置",
                tone: "high",
              },
              {
                label: "每周",
                pct: 22,
                valueText: "22%",
                resetText: "3天后重置",
                tone: "low",
                variant: "weekly",
                isBottleneck: true,
              },
            ],
            note: "⚠ Network timeout",
            isError: true,
          },
        } satisfies TipRenderPacket,
      });
    });

    expect(screen.getByText("Antigravity (Claude)")).toBeVisible();
    expect(screen.getByText("4小时后重置")).toBeVisible();
    expect(screen.getByText("⚠ Network timeout")).toHaveClass(
      "qw-tip-note-error",
    );
    expect(document.documentElement.classList.contains("dark")).toBe(false);

    act(() => {
      emit({
        payload: {
          seq: 4,
          payload: {
            kind: "today",
            dark: false,
            today: {
              label: "今日",
              tokensText: "12.8M",
              requestsText: "148 次",
              costText: "$3.42",
              breakdown: [
                { label: "输入", value: "1.2M" },
                { label: "输出", value: "340K" },
              ],
            },
          },
        } satisfies TipRenderPacket,
      });
    });
    expect(screen.getByText("输入")).toBeVisible();
    expect(screen.getByText("1.2M")).toBeVisible();

    act(() => {
      emit({
        payload: {
          seq: 5,
          payload: {
            kind: "status",
            dark: false,
            title: "刚刚更新",
          },
        } satisfies TipRenderPacket,
      });
    });
    expect(screen.getByText("刚刚更新")).toBeVisible();
  });

  it("applies dark class synchronously before reporting layout and deduplicates identical seq", async () => {
    const packet: TipRenderPacket = {
      seq: 7,
      payload: {
        kind: "status",
        dark: true,
        title: "已同步",
      },
    };
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockReturnValue({
        x: 0,
        y: 0,
        left: 0,
        top: 0,
        right: 120,
        bottom: 36,
        width: 120,
        height: 36,
        toJSON: () => ({}),
      });
    let darkAtLayoutCall: boolean | null = null;
    vi.mocked(quotaWidgetApi.tipLayout).mockImplementation(async () => {
      darkAtLayoutCall = document.documentElement.classList.contains("dark");
    });
    vi.mocked(quotaWidgetApi.tipBootstrap).mockResolvedValue(packet);

    render(<QuotaWidgetTip />);
    await waitFor(() => {
      expect(quotaWidgetApi.tipLayout).toHaveBeenCalledTimes(1);
    });
    expect(darkAtLayoutCall).toBe(true);

    // 冷启动事件回放同一 seq 时不得重复触发布局显窗
    const emit = eventHandlers.get(WIDGET_TIP_DATA_EVENT)!;
    act(() => {
      emit({ payload: { ...packet } });
    });
    expect(quotaWidgetApi.tipLayout).toHaveBeenCalledTimes(1);
    rectSpy.mockRestore();
  });
});
