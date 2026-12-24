import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type StatsOptions } from "../lib/api";
import { cn, Label, Select } from "./ui";

const HOURS = Array.from({ length: 24 }, (_, h) => h);
const TOPS = [0, 3, 5, 10, 15, 20];
const LINES = ["contents", "uploaded", "now", "top_contents", "gains", "decimals"] as const;
/** Shortcuts: one every n hours from midnight, the usual two, or none. */
const PRESETS: [string, number[]][] = [
  ["statsEveryHour", HOURS],
  ["statsEvery2", HOURS.filter((h) => h % 2 === 0)],
  ["statsEvery6", HOURS.filter((h) => h % 6 === 0)],
  ["statsTwice", [10, 22]],
  ["statsNever", []],
];

/** How many places of a ranking are shown (0 = none). */
function Places({ id, label, help, value, onChange }: { id: string; label: string; help?: string; value: number; onChange: (n: number) => void }) {
  const { t } = useTranslation();
  return (
    <div>
      <Label htmlFor={id}>{label}</Label>
      <Select id={id} value={value} onChange={(e) => onChange(Number(e.target.value))}>
        {[...new Set([...TOPS, value])].sort((a, b) => a - b).map((n) => (
          <option key={n} value={n}>
            {n ? `Top ${n}` : t("settings.statsNoTop")}
          </option>
        ))}
      </Select>
      {help && <p className="mt-1 text-xs text-muted">{help}</p>}
    </div>
  );
}

const clock = (h: number) => `${String(h).padStart(2, "0")}:00`;

/** The message's only tags are <b> and <i>, not nested, and names come escaped. */
function Message({ html }: { html: string }) {
  const text = (s: string) => s.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&amp;/g, "&");
  return (
    <div className="max-h-[44rem] overflow-y-auto whitespace-pre-wrap break-words rounded-lg border border-line bg-surface-2 p-3 text-sm">
      {html.split(/(<b>.*?<\/b>|<i>.*?<\/i>)/).map((part, i) => {
        if (i % 2 === 0) return text(part);
        const inner = text(part.slice(3, -4));
        return part.startsWith("<b>") ? <b key={i}>{inner}</b> : <i key={i}>{inner}</i>;
      })}
    </div>
  );
}

/** When the Telegram summary is sent and what it says, with a preview. */
export default function StatsReport({ value, onChange }: { value: StatsOptions; onChange: (v: StatsOptions) => void }) {
  const { t } = useTranslation();
  const [html, setHtml] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Ask again only when what it says changes, a moment after the last click.
  const shown = JSON.stringify(value);
  useEffect(() => {
    let alive = true;
    const timer = setTimeout(() => {
      api
        .telegramStatsPreview(JSON.parse(shown))
        .then((r) => alive && (setHtml(r.html), setError(null)))
        .catch((e) => alive && (setHtml(null), setError(e instanceof Error ? e.message : String(e))));
    }, 250);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [shown]);
  const hours = new Set(value.hours);
  const setHours = (h: number[]) => onChange({ ...value, hours: [...h].sort((a, b) => a - b) });
  return (
    <div className="mt-5 grid gap-5 border-t border-line pt-4 xl:grid-cols-2">
      <div className="space-y-5">
        <fieldset>
          <legend className="mb-1 text-sm font-medium">{t("settings.statsHours")}</legend>
          <p className="mb-2 text-xs text-muted">{value.hours.length ? t("settings.statsTimes", { count: value.hours.length }) : t("settings.statsNoHours")}</p>
          <div className="mb-2 flex flex-wrap gap-1.5">
            {PRESETS.map(([key, list]) => (
              <button
                key={key}
                type="button"
                onClick={() => setHours(list)}
                className="rounded-md border border-line px-2 py-1 text-xs font-medium text-muted hover:text-fg"
              >
                {t(`settings.${key}`)}
              </button>
            ))}
          </div>
          <div className="grid grid-cols-4 gap-1.5 sm:grid-cols-6 md:grid-cols-8 xl:grid-cols-6">
            {HOURS.map((h) => (
              <button
                key={h}
                type="button"
                aria-pressed={hours.has(h)}
                onClick={() => setHours(hours.has(h) ? value.hours.filter((x) => x !== h) : [...value.hours, h])}
                className={cn(
                  "rounded-md border py-1.5 text-xs font-medium tabular-nums transition",
                  hours.has(h) ? "border-accent bg-accent-soft text-accent" : "border-line text-muted hover:text-fg",
                )}
              >
                {clock(h)}
              </button>
            ))}
          </div>
        </fieldset>
        <Places id="tg-stats-top" label={t("settings.statsTop")} value={value.top} onChange={(top) => onChange({ ...value, top })} />
        <Places
          id="tg-stats-fastest"
          label={t("settings.statsFastest")}
          help={t("settings.statsFastestHelp")}
          value={value.fastest ? value.fastest_top : 0}
          onChange={(n) => onChange({ ...value, fastest: n > 0, fastest_top: n || value.fastest_top })}
        />
        <div>
          <Label htmlFor="tg-stats-speed">{t("settings.statsSpeed")}</Label>
          <Select id="tg-stats-speed" value={value.bits ? "bits" : "bytes"} onChange={(e) => onChange({ ...value, bits: e.target.value === "bits" })}>
            <option value="bytes">{t("settings.statsBytes")}</option>
            <option value="bits">{t("settings.statsBits")}</option>
          </Select>
          <p className="mt-1 text-xs text-muted">{t("settings.statsSpeedHelp")}</p>
        </div>
        <fieldset className="space-y-2">
          <legend className="mb-1 text-sm font-medium">{t("settings.statsLines")}</legend>
          {LINES.map((k) => (
            <label key={k} className="flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                checked={value[k]}
                disabled={k === "top_contents" && value.top === 0}
                onChange={(e) => onChange({ ...value, [k]: e.target.checked })}
              />
              {t(`settings.statsLine_${k}`)}
            </label>
          ))}
        </fieldset>
      </div>
      <div>
        <p className="mb-1 text-sm font-medium">{t("settings.statsPreview")}</p>
        {error ? <p className="text-sm text-bad">{error}</p> : html !== null && <Message html={html} />}
      </div>
    </div>
  );
}
