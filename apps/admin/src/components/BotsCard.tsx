import { ExternalLink, Pencil, Plus, Trash } from "lucide-react";
import { useEffect, useState } from "react";
import i18n from "i18next";
import { useTranslation } from "react-i18next";
import { api, type AiInput, type BotInput, type Reasoning, type BotTestAnswer, type TalkingBot } from "../lib/api";
import { CLOUDFLARE_KEYS, MODELS, NEW_BOT } from "../lib/botDefaults";
import { Button, Card, Input, Label, Notice, SectionTitle, Select, Spinner, Status, Textarea } from "./ui";

type Msg = { tone: "good" | "bad" | "info"; text: string };

const SPONTANEOUS = [0, 2, 5, 10, 20, 35];
const DELAYS = [0, 5, 10, 15, 25, 40, 60, 120, 240];
const QUIET = [1, 2, 5, 10, 15, 30, 60, 120, 240];
const HOLD = [0, 1, 2, 3, 5, 10, 15, 30, 60];
const MEMORY = [0, 5, 10, 20, 30, 50, 100, 200];

const message = (e: unknown) => {
  const text = e instanceof Error ? e.message : String(e);
  return (i18n.t("bots.errors", { returnObjects: true }) as unknown as Record<string, string>)[text] ?? text;
};

/** The saved bot as a form: the secrets never come back from the server. */
function toForm({ telegram_token_set: _t, status: _s, neurons_today: _n, primary, backup, ...options }: TalkingBot): BotInput {
  const ai = ({ key_set: _k, ...a }: TalkingBot["primary"]): AiInput => ({ ...a, api_key: "" });
  return { ...options, telegram_token: "", primary: ai(primary), backup: backup && ai(backup) };
}

function BotStatus({ bot }: { bot: TalkingBot }) {
  const { t } = useTranslation();
  const s = bot.status;
  if (!bot.enabled) return <Status tone="neutral">{t("bots.off")}</Status>;
  if (s.telegram_error) return <Status tone="bad">{t("bots.tgError")}</Status>;
  if (!s.listening) return <Status tone="warn">{t("bots.connecting")}</Status>;
  if (!bot.chat_id) return <Status tone="warn">{t("bots.noChat")}</Status>;
  return <Status tone="good" pulse>{t("bots.listening")}</Status>;
}

function Block({ title, hint, children }: { title: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="border-t border-line pt-4">
      <h3 className="font-semibold">{title}</h3>
      {hint && <p className="mt-0.5 text-sm text-muted">{hint}</p>}
      <div className="mt-3 grid gap-3 sm:grid-cols-2">{children}</div>
    </div>
  );
}

const Hint = ({ children }: { children: React.ReactNode }) => <p className="mt-1 text-xs text-muted">{children}</p>;

/** Cloudflare's free neurons for a day; they start over at 00:00 UTC. */
const FREE_NEURONS = 10_000;
const spentToday = (neurons: number) => ({
  p: ((neurons / FREE_NEURONS) * 100).toLocaleString(i18n.language, { maximumFractionDigits: 1 }),
  at: new Date(new Date().setUTCHours(24, 0, 0, 0)).toLocaleTimeString(i18n.language, { hour: "2-digit", minute: "2-digit" }),
});

const modelName = (id: string) => MODELS.find((m) => m.id === id)?.name ?? id;
const LEVELS: Reasoning[] = ["off", "low", "medium", "high"];

function AiFields({ value, keySet, onChange }: { value: AiInput; keySet: boolean; onChange: (v: AiInput) => void }) {
  const { t } = useTranslation();
  const [custom, setCustom] = useState(!MODELS.some((m) => m.id === value.model));
  const levels = (!custom && MODELS.find((m) => m.id === value.model)?.reasoning) || LEVELS;
  // Models with only two levels say on and off.
  const level = (r: Reasoning) => t(levels.length === 2 && r !== "off" ? "bots.reasoning_on" : `bots.reasoning_${r}`);
  return (
    <>
      <div>
        <Label htmlFor="bot-key">{t("bots.key")}</Label>
        <Input id="bot-key" type="password" autoComplete="off" value={value.api_key} placeholder={keySet ? t("bots.keySaved") : ""} onChange={(e) => onChange({ ...value, api_key: e.target.value })} />
        <Hint>
          <a className="inline-flex items-center gap-1 text-accent hover:underline" href={CLOUDFLARE_KEYS} target="_blank" rel="noreferrer">
            {t("bots.getKey")} <ExternalLink size={12} />
          </a>
        </Hint>
      </div>
      <div>
        <Label htmlFor="bot-account">{t("bots.account")}</Label>
        <Input id="bot-account" autoComplete="off" className="font-mono" value={value.account_id} onChange={(e) => onChange({ ...value, account_id: e.target.value })} />
        <Hint>{t("bots.accountHint")}</Hint>
      </div>
      <div>
        <Label htmlFor="bot-model">{t("bots.model")}</Label>
        <Select
          id="bot-model"
          className="w-full"
          value={custom ? "" : value.model}
          onChange={(e) => {
            const m = MODELS.find((x) => x.id === e.target.value);
            setCustom(!m);
            onChange({ ...value, model: m?.id ?? "", reasoning: m?.reasoning[0] ?? "off" });
          }}
        >
          {MODELS.map((m) => (
            <option key={m.id} value={m.id}>{m.name}</option>
          ))}
          <option value="">{t("bots.otherModel")}</option>
        </Select>
        {custom && (
          <Input className="mt-2 font-mono" aria-label={t("bots.modelName")} placeholder="@cf/…" value={value.model} onChange={(e) => onChange({ ...value, model: e.target.value })} />
        )}
      </div>
      <div>
        <Label htmlFor="bot-reasoning">{t("bots.reasoning")}</Label>
        <Select id="bot-reasoning" className="w-full" value={levels.includes(value.reasoning) ? value.reasoning : levels[0]} onChange={(e) => onChange({ ...value, reasoning: e.target.value as Reasoning })}>
          {levels.map((r) => (
            <option key={r} value={r}>{level(r)}</option>
          ))}
        </Select>
        <Hint>{t("bots.reasoningHint")}</Hint>
      </div>
    </>
  );
}

/** Asks the AI as the bot would, with what is on screen. */
function TryIt({ form }: { form: BotInput }) {
  const { t } = useTranslation();
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [answer, setAnswer] = useState<(BotTestAnswer & { model: string }) | null>(null);
  const [error, setError] = useState<string | null>(null);
  const ask = async () => {
    setBusy(true);
    setError(null);
    setAnswer(null);
    try {
      const r = await api.testBot(form, text, false);
      setAnswer({ ...r, model: modelName(form.primary.model) });
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Block title={t("bots.try")} hint={t("bots.tryHint")}>
      <div className="space-y-3 sm:col-span-2">
        <Input aria-label={t("bots.tryPlaceholder")} placeholder={t("bots.tryPlaceholder")} value={text} onChange={(e) => setText(e.target.value)} />
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="outline" disabled={busy || !text.trim()} onClick={ask}>{t("bots.tryIt")}</Button>
          {busy && <span className="inline-flex items-center gap-2 text-sm text-muted"><Spinner /> {t("bots.thinking")}</span>}
        </div>
        {error && <Notice tone="bad">{error}</Notice>}
        {answer?.error && (
          <Notice tone="bad">
            {t(`bots.err_${answer.error.kind}`)}
            <div className="mt-0.5 text-xs opacity-80">{answer.error.detail}</div>
          </Notice>
        )}
        {answer?.text && (
          <div className="rounded-lg border border-line bg-surface p-3 text-sm">
            <div className="font-medium text-accent">{form.name || t("bots.newBot")}</div>
            <div className="whitespace-pre-wrap break-words">{answer.text}</div>
            <div className="mt-1 text-xs text-muted">
              {[
                answer.model,
                `${(answer.millis / 1000).toLocaleString(i18n.language, { maximumFractionDigits: 1 })} s`,
                answer.neurons && t("bots.spent", { n: answer.neurons.toLocaleString(i18n.language, { maximumFractionDigits: 1 }), left: Math.floor(FREE_NEURONS / answer.neurons).toLocaleString(i18n.language) }),
              ].filter(Boolean).join(" · ")}
            </div>
          </div>
        )}
      </div>
    </Block>
  );
}

function BotForm({ initial, saved, onSaved, onCancel }: { initial: BotInput; saved?: TalkingBot; onSaved: () => void; onCancel: () => void }) {
  const { t } = useTranslation();
  const [form, setForm] = useState(initial);
  const [topic, setTopic] = useState(initial.topic_id ? String(initial.topic_id) : "");
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<Msg | null>(null);
  const [check, setCheck] = useState<Msg[]>([]);
  const set = (change: Partial<BotInput>) => setForm((f) => ({ ...f, ...change }));
  const number = (v: string, most = 100_000) => Math.max(0, Math.min(most, Math.trunc(Number(v)) || 0));
  const save = async () => {
    setBusy(true);
    setMsg(null);
    try {
      await api.saveBot(form);
      onSaved();
    } catch (e) {
      setMsg({ tone: "bad", text: message(e) });
      setBusy(false);
    }
  };
  const checkTelegram = async () => {
    setCheck([{ tone: "info", text: t("bots.checking") }]);
    try {
      const c = await api.checkBotTelegram(form);
      const out: Msg[] = [{ tone: "good", text: [t("bots.checkOk", { u: c.username }), c.chat_title && t("bots.checkChat", { c: c.chat_title })].filter(Boolean).join(" ") }];
      if (c.chat_error) out.push({ tone: "bad", text: t("bots.checkChatBad", { e: c.chat_error }) });
      if (!c.reads_all) out.push({ tone: "info", text: t("bots.checkPrivacy") });
      setCheck(out);
    } catch (e) {
      setCheck([{ tone: "bad", text: message(e) }]);
    }
  };
  const seen = saved?.status.seen_chats ?? [];
  const times = [...new Set([...SPONTANEOUS, form.spontaneous])].sort((a, b) => a - b);
  const delays = [...new Set([...DELAYS, form.delay_secs])].sort((a, b) => a - b);
  const quiet = [...new Set([...QUIET, form.quiet_mins])].sort((a, b) => a - b);
  const hold = [...new Set([...HOLD, form.hold_mins])].sort((a, b) => a - b);
  const memory = [...new Set([...MEMORY, form.memory])].sort((a, b) => a - b);
  return (
    <div className="space-y-5 rounded-lg border border-line bg-surface-2 p-4">
      <div className="flex flex-wrap items-end gap-4">
        <div className="min-w-48 flex-1">
          <Label htmlFor="bot-name">{t("bots.name")}</Label>
          <Input id="bot-name" maxLength={40} placeholder="Rebornito" value={form.name} onChange={(e) => set({ name: e.target.value })} />
        </div>
        <label className="flex h-9 items-center gap-2 text-sm font-medium">
          <input type="checkbox" className="size-4 accent-[var(--accent)]" checked={form.enabled} onChange={(e) => set({ enabled: e.target.checked })} />
          {t("bots.turnOn")}
        </label>
      </div>

      <Block title={t("bots.telegram")}>
        <div className="sm:col-span-2">
          <Label htmlFor="bot-token">{t("bots.token")}</Label>
          <Input id="bot-token" type="password" autoComplete="off" value={form.telegram_token} placeholder={saved?.telegram_token_set ? t("bots.keySaved") : ""} onChange={(e) => set({ telegram_token: e.target.value })} />
          <Hint>{t("bots.tokenHint")}</Hint>
        </div>
        <div>
          <Label htmlFor="bot-chat">{t("bots.chat")}</Label>
          <Input id="bot-chat" value={form.chat_id} placeholder="-1001234567890" onChange={(e) => set({ chat_id: e.target.value })} />
          <Hint>{t("bots.chatHint")}</Hint>
        </div>
        <div>
          <Label htmlFor="bot-topic">{t("bots.topic")}</Label>
          <Input
            id="bot-topic"
            inputMode="numeric"
            value={topic}
            onChange={(e) => {
              const v = e.target.value.replace(/\D/g, "").slice(0, 12);
              setTopic(v);
              set({ topic_id: Number(v) || null });
            }}
          />
          <Hint>{t("bots.topicHint")}</Hint>
        </div>
        {seen.length > 0 && (
          <div className="flex flex-wrap items-center gap-2 text-sm sm:col-span-2">
            {t("bots.seen")}
            {seen.map((c) => (
              <Button key={c.id} size="sm" variant="outline" onClick={() => set({ chat_id: c.id })}>{c.title}</Button>
            ))}
          </div>
        )}
        <div className="space-y-2 sm:col-span-2">
          <Button variant="outline" disabled={!form.telegram_token.trim() && !saved?.telegram_token_set} onClick={checkTelegram}>{t("bots.check")}</Button>
          {check.map((c) => <Notice key={c.text} tone={c.tone}>{c.text}</Notice>)}
        </div>
      </Block>

      <Block title={t("bots.ai")}>
        <AiFields value={form.primary} keySet={!!saved?.primary.key_set} onChange={(primary) => set({ primary })} />
      </Block>

      <Block title={t("bots.how")}>
        <div className="sm:col-span-2">
          <Label htmlFor="bot-personality">{t("bots.personality")}</Label>
          <Textarea id="bot-personality" className="min-h-20 font-sans" value={form.personality} onChange={(e) => set({ personality: e.target.value })} />
          <Hint>{t("bots.personalityHint")} {t("bots.faqSize", { n: form.personality.length.toLocaleString() })}</Hint>
        </div>
        <div>
          <Label htmlFor="bot-reply">{t("bots.replyTo")}</Label>
          <Select id="bot-reply" className="w-full" value={form.reply_to} onChange={(e) => set({ reply_to: e.target.value as BotInput["reply_to"] })}>
            <option value="mentions">{t("bots.replyMentions")}</option>
            <option value="everyone">{t("bots.replyEveryone")}</option>
          </Select>
          {form.reply_to === "everyone" && <Hint>{t("bots.replyEveryoneHint")}</Hint>}
        </div>
        {form.reply_to === "everyone" && (
          <>
            <div>
              <Label htmlFor="bot-quiet">{t("bots.quiet")}</Label>
              <Select id="bot-quiet" className="w-full" value={form.quiet_mins} onChange={(e) => set({ quiet_mins: Number(e.target.value) })}>
                {quiet.map((n) => <option key={n} value={n}>{t("bots.quietMins", { n })}</option>)}
              </Select>
            </div>
            <div>
              <Label htmlFor="bot-hold">{t("bots.hold")}</Label>
              <Select id="bot-hold" className="w-full" value={form.hold_mins} onChange={(e) => set({ hold_mins: Number(e.target.value) })}>
                {hold.map((n) => <option key={n} value={n}>{n ? t("bots.holdMins", { n }) : t("bots.delayNone")}</option>)}
              </Select>
              <Hint>{t("bots.holdHint")}</Hint>
            </div>
          </>
        )}
        <div>
          <Label htmlFor="bot-spontaneous">{t("bots.spontaneous")}</Label>
          <Select id="bot-spontaneous" className="w-full" disabled={form.reply_to === "everyone"} value={form.spontaneous} onChange={(e) => set({ spontaneous: Number(e.target.value) })}>
            {times.map((n) => <option key={n} value={n}>{n ? t("bots.times", { n }) : t("bots.never")}</option>)}
          </Select>
        </div>
        <div>
          <Label htmlFor="bot-person">{t("bots.perPerson")}</Label>
          <Input id="bot-person" type="number" min={0} value={form.per_person} onChange={(e) => set({ per_person: number(e.target.value) })} />
          <Hint>{t("bots.limitHint")}</Hint>
        </div>
        <div>
          <Label htmlFor="bot-day">{t("bots.perDay")}</Label>
          <Input id="bot-day" type="number" min={0} value={form.per_day} onChange={(e) => set({ per_day: number(e.target.value) })} />
          <Hint>{t("bots.limitHint")}</Hint>
        </div>
        <div>
          <Label htmlFor="bot-delay">{t("bots.delay")}</Label>
          <Select id="bot-delay" className="w-full" value={form.delay_secs} onChange={(e) => set({ delay_secs: Number(e.target.value) })}>
            {delays.map((n) => <option key={n} value={n}>{n ? t("bots.delaySecs", { n }) : t("bots.delayNone")}</option>)}
          </Select>
        </div>
        <div>
          <Label htmlFor="bot-memory">{t("bots.memory")}</Label>
          <Select id="bot-memory" className="w-full" value={form.memory} onChange={(e) => set({ memory: Number(e.target.value) })}>
            {memory.map((n) => <option key={n} value={n}>{n || t("bots.never")}</option>)}
          </Select>
        </div>
        <label className="flex items-start gap-2 text-sm sm:col-span-2">
          <input type="checkbox" className="mt-0.5 size-4 shrink-0 accent-[var(--accent)]" checked={form.obey_admins} onChange={(e) => set({ obey_admins: e.target.checked })} />
          {t("bots.obeyAdmins")}
        </label>
      </Block>

      <Block title={t("bots.knows")}>
        <div className="sm:col-span-2">
          <Label htmlFor="bot-faq">{t("bots.faq")}</Label>
          <Textarea id="bot-faq" className="min-h-64" value={form.faq} onChange={(e) => set({ faq: e.target.value })} />
          <Hint>{t("bots.faqHint")} {t("bots.faqSize", { n: form.faq.length.toLocaleString() })}</Hint>
        </div>
        <div className="sm:col-span-2">
          <Label htmlFor="bot-faq-send">{t("bots.faqSend")}</Label>
          <Input id="bot-faq-send" type="number" min={0} className="sm:max-w-48" value={form.faq_send} onChange={(e) => set({ faq_send: number(e.target.value, 400_000) })} />
          <Hint>{t("bots.faqSendHint")}</Hint>
        </div>
        <label className="flex items-start gap-2 text-sm sm:col-span-2">
          <input type="checkbox" className="mt-0.5 size-4 shrink-0 accent-[var(--accent)]" checked={form.see_stats} onChange={(e) => set({ see_stats: e.target.checked })} />
          {t("bots.seeStats")}
        </label>
        <label className="flex items-start gap-2 text-sm sm:col-span-2">
          <input type="checkbox" className="mt-0.5 size-4 shrink-0 accent-[var(--accent)]" checked={form.see_catalog} onChange={(e) => set({ see_catalog: e.target.checked })} />
          {t("bots.seeCatalog")}
        </label>
      </Block>

      <TryIt form={form} />

      <div className="space-y-3 border-t border-line pt-4">
        <p className="text-xs text-muted">{t("bots.privacy")}</p>
        {msg && <Notice tone={msg.tone} onClose={() => setMsg(null)}>{msg.text}</Notice>}
        <div className="flex flex-wrap gap-2">
          <Button disabled={busy || !form.name.trim()} onClick={save}>{t("bots.save")}</Button>
          <Button variant="ghost" onClick={onCancel}>{t("bots.cancel")}</Button>
        </div>
      </div>
    </div>
  );
}

/** Ajustes → Bots: every bot with its own Telegram, AI, group and FAQ. */
export default function BotsCard() {
  const { t } = useTranslation();
  const [bots, setBots] = useState<TalkingBot[] | null>(null);
  const [max, setMax] = useState(10);
  /** Id of the bot being edited, or `new`. */
  const [open, setOpen] = useState<string | null>(null);
  const [msg, setMsg] = useState<Msg | null>(null);
  const [offline, setOffline] = useState<string | null>(null);
  const load = () =>
    api
      .bots()
      .then((r) => {
        setBots(r.bots);
        setMax(r.max);
        setOffline(null);
        // Removed from another window while it was open here.
        setOpen((id) => (id === null || id === "new" || r.bots.some((b) => b.id === id) ? id : null));
      })
      .catch((e) => setOffline(message(e)));
  useEffect(() => {
    load();
    const every = setInterval(load, 10_000);
    return () => clearInterval(every);
  }, []);
  const saved = () => {
    setOpen(null);
    setMsg({ tone: "good", text: t("bots.saved") });
    load();
  };
  return (
    <Card>
      <SectionTitle
        hint={t("bots.hint")}
        action={
          bots && bots.length < max && !open ? (
            <Button size="sm" onClick={() => setOpen("new")}><Plus size={14} /> {t("bots.add")}</Button>
          ) : undefined
        }
      >
        {t("bots.title")}
      </SectionTitle>
      <div className="space-y-3">
        {offline && <Notice tone="bad">{offline}</Notice>}
        {msg && <Notice tone={msg.tone} onClose={() => setMsg(null)}>{msg.text}</Notice>}
        {bots?.length === 0 && !open && <p className="text-sm text-muted">{t("bots.empty")}</p>}
        {bots?.map((b) =>
          open === b.id ? (
            <BotForm key={b.id} initial={toForm(b)} saved={b} onSaved={saved} onCancel={() => setOpen(null)} />
          ) : (
            <div key={b.id} className="flex flex-wrap items-center gap-2 rounded-lg border border-line p-3 text-sm">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-medium">{b.name}</span>
                  {b.status.username && <span className="text-muted">@{b.status.username}</span>}
                  <BotStatus bot={b} />
                </div>
                <div className="mt-0.5 text-xs text-muted">
                  {[
                    `Cloudflare · ${modelName(b.primary.model)}`,
                    b.enabled && t("bots.today", { n: b.status.answers_today }),
                  ].filter(Boolean).join(" · ")}
                </div>
                {b.neurons_today !== null && <div className="mt-0.5 text-xs text-muted">{t("bots.spentToday", spentToday(b.neurons_today))}</div>}
                {b.enabled && b.status.telegram_error && <div className="mt-1 text-xs text-bad">{b.status.telegram_error}</div>}
                {b.enabled && b.status.ai_error && <div className="mt-1 text-xs text-warn">{t("bots.aiError", { e: b.status.ai_error })}</div>}
              </div>
              <Button size="sm" variant="ghost" disabled={!!open} onClick={() => { setMsg(null); setOpen(b.id); }}><Pencil size={14} /> {t("bots.edit")}</Button>
              <Button
                size="sm"
                variant="danger"
                disabled={!!open}
                onClick={async () => {
                  if (!confirm(t("bots.removeConfirm", { name: b.name }))) return;
                  try {
                    await api.deleteBot(b.id);
                    setMsg({ tone: "good", text: t("bots.removed") });
                  } catch (e) {
                    setMsg({ tone: "bad", text: message(e) });
                  }
                  load();
                }}
              >
                <Trash size={14} /> {t("bots.remove")}
              </Button>
            </div>
          ),
        )}
        {open === "new" && <BotForm initial={NEW_BOT} onSaved={saved} onCancel={() => setOpen(null)} />}
      </div>
    </Card>
  );
}
