import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  WIDGET_TIP_DATA_EVENT,
  quotaWidgetApi,
  type TipRenderPacket,
  type TipTodayBlock,
  type TipTone,
} from "./api";

function cx(...classes: Array<string | false | null | undefined>): string {
  return classes.filter(Boolean).join(" ");
}

function barFillWidth(pct: number): string {
  if (!Number.isFinite(pct) || pct <= 0) return "0%";
  return `${Math.max(4, Math.min(100, pct))}%`;
}

function toneClass(tone: TipTone | undefined): string | undefined {
  switch (tone) {
    case "warn":
      return "qw-tip-tone-warn";
    case "danger":
      return "qw-tip-tone-danger";
    case "balance":
      return "qw-tip-tone-balance";
    default:
      return undefined;
  }
}

function TodaySummary({
  today,
  compact = false,
}: {
  today: TipTodayBlock;
  compact?: boolean;
}) {
  return (
    <div className={cx("qw-tip-today", compact && "qw-tip-today-compact")}>
      <span className="qw-tip-today-label">{today.label}</span>
      <span className="qw-tip-today-metrics">
        <span className="qw-tip-today-tokens">{today.tokensText}</span>
        {today.requestsText && (
          <span className="qw-tip-today-sep" aria-hidden="true">
            ·
          </span>
        )}
        {today.requestsText && (
          <span className="qw-tip-today-meta">{today.requestsText}</span>
        )}
        {today.costText && (
          <span className="qw-tip-today-sep" aria-hidden="true">
            ·
          </span>
        )}
        {today.costText && (
          <span className="qw-tip-today-meta">{today.costText}</span>
        )}
      </span>
    </div>
  );
}

/** 独立穿透式、无焦点自定义悬浮 Tip 窗口内容（复用 `quota-widget.html#tip`）。 */
export function QuotaWidgetTip() {
  const shellRef = useRef<HTMLDivElement>(null);
  const [packet, setPacket] = useState<TipRenderPacket | null>(null);

  useEffect(() => {
    document.documentElement.dataset.window = "tip";
    let active = true;

    const applyPacket = (next: TipRenderPacket | null) => {
      if (!active || !next) return;
      setPacket((prev) => (!prev || next.seq > prev.seq ? next : prev));
    };

    const unlisten = listen<TipRenderPacket>(
      WIDGET_TIP_DATA_EVENT,
      ({ payload }) => {
        applyPacket(payload);
      },
    );

    if (typeof quotaWidgetApi.tipBootstrap === "function") {
      void quotaWidgetApi
        .tipBootstrap()
        .then(applyPacket)
        .catch(() => {});
    }

    return () => {
      active = false;
      void unlisten.then((fn) => fn());
    };
  }, []);

  useLayoutEffect(() => {
    if (!packet || !shellRef.current) return;
    document.documentElement.classList.toggle(
      "dark",
      Boolean(packet.payload.dark),
    );
    const rect = shellRef.current.getBoundingClientRect();
    const width = Math.ceil(rect.width);
    const height = Math.ceil(rect.height);
    if (width <= 0 || height <= 0) return;
    void quotaWidgetApi.tipLayout?.(packet.seq, width, height)?.catch(() => {});
  }, [packet]);

  if (!packet) {
    return null;
  }

  const { payload } = packet;

  return (
    <div ref={shellRef} className="qw-tip-shell">
      <div className="qw-tip-card" data-kind={payload.kind} role="tooltip">
        {payload.kind === "status" && (
          <span className="qw-tip-status-text">{payload.title}</span>
        )}

        {payload.kind === "capsule" && (
          <>
            {payload.today && <TodaySummary today={payload.today} />}
            {payload.overviewRows && payload.overviewRows.length > 0 && (
              <div className="qw-tip-list">
                {payload.overviewRows.map((row) => (
                  <div
                    key={row.key}
                    className="qw-tip-row"
                    data-active={row.active ? "true" : undefined}
                    data-tone={row.tone}
                  >
                    <div className="qw-tip-row-head">
                      <span className="qw-tip-row-name">{row.name}</span>
                      {row.resetText && (
                        <span className="qw-tip-row-reset">
                          {row.resetText}
                        </span>
                      )}
                      <span
                        className={cx("qw-tip-row-val", toneClass(row.tone))}
                      >
                        {row.valueText}
                      </span>
                    </div>
                    {(row.pct != null || row.subline) && (
                      <div className="qw-tip-row-sub">
                        {row.pct != null && (
                          <div className="qw-tip-bar" aria-hidden="true">
                            <span
                              className="qw-tip-bar-fill"
                              data-tone={row.tone}
                              data-variant={row.variant ?? "default"}
                              style={{ width: barFillWidth(row.pct) }}
                            />
                          </div>
                        )}
                        {row.subline && (
                          <span className="qw-tip-subline">{row.subline}</span>
                        )}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}
            {payload.note && (
              <div
                className={cx(
                  "qw-tip-note",
                  payload.isError && "qw-tip-note-error",
                )}
              >
                {payload.note}
              </div>
            )}
          </>
        )}

        {(payload.kind === "dot" || payload.kind === "row") && (
          <>
            <div className="qw-tip-header">
              <div className="qw-tip-title-group">
                <span className="qw-tip-title">{payload.title}</span>
                {payload.subtitle && (
                  <span className="qw-tip-subtitle">{payload.subtitle}</span>
                )}
              </div>
              {payload.primaryText && (
                <span
                  className={cx(
                    "qw-tip-primary",
                    toneClass(payload.primaryTone),
                  )}
                >
                  {payload.primaryText}
                </span>
              )}
            </div>
            {payload.tiers && payload.tiers.length > 0 && (
              <div className="qw-tip-tiers">
                {payload.tiers.map((tier, idx) => (
                  <div
                    key={`${tier.label}-${idx}`}
                    className="qw-tip-tier"
                    data-bottleneck={tier.isBottleneck ? "true" : undefined}
                  >
                    <div className="qw-tip-tier-head">
                      <span className="qw-tip-tier-label">{tier.label}</span>
                      {tier.resetText && (
                        <span className="qw-tip-tier-reset">
                          {tier.resetText}
                        </span>
                      )}
                      <span
                        className={cx("qw-tip-tier-val", toneClass(tier.tone))}
                      >
                        {tier.valueText}
                      </span>
                    </div>
                    {tier.pct != null && (
                      <div
                        className="qw-tip-bar qw-tip-bar-tier"
                        aria-hidden="true"
                      >
                        <span
                          className="qw-tip-bar-fill"
                          data-tone={tier.tone}
                          data-variant={tier.variant ?? "default"}
                          style={{ width: barFillWidth(tier.pct) }}
                        />
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}
            {payload.meta && <div className="qw-tip-meta">{payload.meta}</div>}
            {payload.note && (
              <div
                className={cx(
                  "qw-tip-note",
                  payload.isError && "qw-tip-note-error",
                )}
              >
                {payload.note}
              </div>
            )}
            {payload.today && <TodaySummary today={payload.today} compact />}
          </>
        )}

        {payload.kind === "today" && payload.today && (
          <>
            <TodaySummary today={payload.today} />
            {payload.today.breakdown && payload.today.breakdown.length > 0 && (
              <div className="qw-tip-breakdown">
                {payload.today.breakdown.map((entry) => (
                  <div key={entry.label} className="qw-tip-breakdown-item">
                    <span className="qw-tip-breakdown-label">
                      {entry.label}
                    </span>
                    <span className="qw-tip-breakdown-val">{entry.value}</span>
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
