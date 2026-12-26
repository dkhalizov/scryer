import type { ReactNode } from "react";
import { useQuery } from "urql";

import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { useTranslate } from "@/lib/context/translate-context";
import { useUiDateTimeFormat } from "@/lib/context/ui-settings-context";
import { watchHistoryStatusQuery } from "@/lib/graphql/queries";
import { useSessionUser } from "@/lib/hooks/use-auth";
import { formatUiDateTime } from "@/lib/utils/date-format";
import { canSeeWatchHistory } from "@/lib/utils/permissions";
import {
  TITLE_CATALOG_WATCHED_STATES,
  type TitleCatalogAdvancedFilters,
  type TitleCatalogWatchedState,
} from "@/lib/utils/title-catalog-query";
import {
  watchAccountName,
  type WatchHistoryStatus,
} from "@/lib/utils/watched-by";

const ANY = "ANY";
const LABEL_KEYS: Record<TitleCatalogWatchedState, string> = {
  NOT_STARTED: "watchedBy.filterNotStarted",
  PARTLY: "watchedBy.filterPartly",
  ALL: "watchedBy.filterAll",
};
const TRIGGER_CLASS_NAME =
  "h-8 w-full min-w-0 rounded-lg border-[var(--scry-border2)] bg-transparent text-[12.5px] text-[var(--scry-body)] shadow-none";

type WatchedFilterValue = TitleCatalogAdvancedFilters["watched"];

/** Shown to administrators with a media server; nobody else sees a trace of it. */
export function WatchedFilter({
  label,
  value,
  onChange,
}: {
  label: ReactNode;
  value: WatchedFilterValue;
  onChange: (value: WatchedFilterValue) => void;
}) {
  const t = useTranslate();
  const dateTimeFormat = useUiDateTimeFormat();
  const allowed = canSeeWatchHistory(useSessionUser());
  const [{ data }] = useQuery<{ watchHistoryStatus: WatchHistoryStatus }>({
    query: watchHistoryStatusQuery,
    pause: !allowed,
    requestPolicy: "network-only",
  });
  const status = allowed ? data?.watchHistoryStatus : null;
  // A saved filter keeps its control, or there would be no way to undo it.
  if (!status || (status.state === "NO_SERVER" && !value)) return null;
  const accounts = [...(status.accounts ?? [])];
  const accountId = value?.accountId;
  if (accountId && !accounts.some((account) => account.id === accountId)) {
    accounts.push({ id: accountId });
  }
  return (
    <div className="mb-4 min-w-0" data-ui="catalog-watched-filter">
      {label}
      <div className="grid gap-2 md:grid-cols-2">
        <Select
          value={value?.state ?? ANY}
          disabled={status.state !== "READ" && !value}
          onValueChange={(state) =>
            onChange(
              state === ANY
                ? null
                : {
                    state: state as TitleCatalogWatchedState,
                    accountId: accountId ?? null,
                  },
            )
          }
        >
          <SelectTrigger
            aria-label={t("watchedBy.filterLabel")}
            className={TRIGGER_CLASS_NAME}
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ANY}>{t("watchedBy.filterAny")}</SelectItem>
            {TITLE_CATALOG_WATCHED_STATES.map((state) => (
              <SelectItem key={state} value={state}>
                {t(LABEL_KEYS[state])}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {value ? (
          <Select
            value={accountId ?? ANY}
            onValueChange={(id) =>
              onChange({ ...value, accountId: id === ANY ? null : id })
            }
          >
            <SelectTrigger
              aria-label={t("watchedBy.label")}
              className={TRIGGER_CLASS_NAME}
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ANY}>{t("watchedBy.filterAnyone")}</SelectItem>
              {accounts.map((account) => (
                <SelectItem key={account.id} value={account.id}>
                  {watchAccountName(t, account)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
      </div>
      <p className="mt-1.5 text-[11.5px] text-[var(--scry-faint)]">
        {status.state === "READ"
          ? t("watchedBy.asOf", {
              time: formatUiDateTime(status.asOf, dateTimeFormat),
            })
          : t("watchedBy.notRead")}{" "}
        {t("watchedBy.counted")}
      </p>
    </div>
  );
}
