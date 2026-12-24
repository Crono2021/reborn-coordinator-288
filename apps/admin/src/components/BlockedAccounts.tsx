import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type BlockedAccount } from "../lib/api";
import { Button, Card, Chip, Notice, SectionTitle, Status } from "./ui";

/** Key under `workers.blocked` that says in words why AllDebrid refused it. */
function why(b: BlockedAccount): string {
  const code = b.code ?? "";
  if (b.suspended) return "suspended";
  if (code === "AUTH_BLOCKED") return "ip";
  if (code === "NO_SERVER" || code === "MAGNET_NO_SERVER") return "server";
  if (code === "MAGNET_TOO_MANY") return "magnets";
  if (code.includes("MUST_BE_PREMIUM") || code === "FREE_TRIAL_LIMIT_REACHED") return "premium";
  return "other";
}

/** AllDebrid accounts that get no hoster jobs for now. Nothing when there are none. */
export default function BlockedAccounts() {
  const { t, i18n } = useTranslation();
  const [rows, setRows] = useState<BlockedAccount[]>([]);
  const [error, setError] = useState<string | null>(null);
  const load = () => api.blockedAccounts().then(setRows);
  useEffect(() => {
    load();
    const i = setInterval(load, 10000);
    return () => clearInterval(i);
  }, []);
  const date = (ts: number) => new Date(ts * 1000).toLocaleString(i18n.language, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });

  const unblock = async (b: BlockedAccount, who: string) => {
    if (!confirm(t("workers.blocked.confirm", { who }))) return;
    try {
      await api.unblockAccount(b.account);
      setError(null);
    } catch (e) {
      setError(t("workers.blocked.failed", { error: e instanceof Error ? e.message : String(e) }));
    }
    load();
  };

  if (rows.length === 0 && !error) return null;
  return (
    <Card>
      <SectionTitle hint={t("workers.blocked.hint")}>{t("workers.blocked.title")}</SectionTitle>
      {error && (
        <Notice tone="bad" onClose={() => setError(null)}>
          {error}
        </Notice>
      )}
      <ul className="divide-y divide-line">
        {rows.map((b) => {
          const who = b.worker ?? t("workers.blocked.unknownWorker");
          const id = b.account.startsWith("ad:") ? b.account.slice(3) : null;
          return (
            <li key={b.account} className="flex flex-col gap-2 py-3 last:pb-0 sm:flex-row sm:items-center sm:gap-4">
              <div className="min-w-0 sm:w-52">
                <div className="truncate font-semibold">{who}</div>
                <div className="truncate text-xs text-muted" title={id ?? undefined}>
                  {id ? t("workers.blocked.fingerprint", { id: id.slice(0, 8) }) : t("workers.blocked.noFingerprint")}
                </div>
              </div>
              <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5" title={b.reason}>
                <Status tone={b.suspended ? "bad" : "warn"}>{t(`workers.blocked.${why(b)}`)}</Status>
                {b.code && <Chip>{b.code}</Chip>}
              </div>
              <div className="text-xs whitespace-nowrap text-muted tabular-nums sm:text-right">
                <div>{t("workers.blocked.from", { when: date(b.banned_at) })}</div>
                <div>{t("workers.blocked.until", { when: date(b.expires_at) })}</div>
              </div>
              <Button size="sm" variant="secondary" className="self-start sm:self-auto" onClick={() => unblock(b, who)}>
                {t("workers.blocked.unblock")}
              </Button>
            </li>
          );
        })}
      </ul>
    </Card>
  );
}
