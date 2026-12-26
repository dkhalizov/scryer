import { userFacingGraphQlErrorMessage } from "../../../lib/graphql/error-message.ts";
import { useEffect, useMemo, useState } from "react";
import { useClient } from "urql";
import { Button } from "@/components/ui/button";
import { FilterableSelect } from "@/components/ui/filterable-select";
import { IntegerInput } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { TimePicker } from "@/components/ui/time-picker";
import { useGlobalStatus } from "@/lib/context/global-status-context";
import { useTranslate } from "@/lib/context/translate-context";
import { updateUpcomingEpisodeSettingsMutation } from "@/lib/graphql/mutations";
import { upcomingEpisodeSettingsQuery } from "@/lib/graphql/queries";
import type { UpcomingEpisodeSettings } from "@/lib/types/settings";

/// The server refuses more.
const MAX_DAYS_AHEAD = 14;
const BROWSER_ZONE = Intl.DateTimeFormat().resolvedOptions().timeZone;

/// fork (P166): when the "Upcoming Episode" notifications go out.
export function UpcomingEpisodeSettingsPanel() {
  const client = useClient();
  const t = useTranslate();
  const setGlobalStatus = useGlobalStatus();
  /// Null until the settings are saved for the first time.
  const [saved, setSaved] = useState<UpcomingEpisodeSettings | null>(null);
  const [draft, setDraft] = useState<UpcomingEpisodeSettings | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let cancelled = false;
    void client
      .query(
        upcomingEpisodeSettingsQuery,
        {},
        { requestPolicy: "network-only" },
      )
      .toPromise()
      .then(({ data, error }) => {
        if (cancelled) return;
        if (error) {
          setGlobalStatus(
            userFacingGraphQlErrorMessage(error, t("status.failedToLoad"), t),
            { level: "ERROR" },
          );
          return;
        }
        setSaved(data.upcomingEpisodeSettings);
        setDraft(
          data.upcomingEpisodeSettings ?? {
            dailyTimeLocal: "09:00",
            daysAhead: 2,
            timeZone: BROWSER_ZONE,
          },
        );
      });
    return () => {
      cancelled = true;
    };
  }, [client, setGlobalStatus, t]);

  // Browsers leave UTC out of their list, and it is the default.
  const savedZone = saved?.timeZone;
  const zones = useMemo(
    () =>
      [
        ...new Set([
          "UTC",
          BROWSER_ZONE,
          ...(savedZone ? [savedZone] : []),
          ...Intl.supportedValuesOf("timeZone"),
        ]),
      ].map((zone) => ({ value: zone, label: zone })),
    [savedZone],
  );

  if (!draft) return null;

  const changed =
    draft.dailyTimeLocal !== saved?.dailyTimeLocal ||
    draft.daysAhead !== saved?.daysAhead ||
    draft.timeZone !== saved?.timeZone;

  const save = async () => {
    setSaving(true);
    try {
      const { data, error } = await client
        .mutation(updateUpcomingEpisodeSettingsMutation, {
          input: {
            dailyTimeLocal: draft.dailyTimeLocal,
            daysAhead: draft.daysAhead,
            timeZone: draft.timeZone,
          },
        })
        .toPromise();
      if (error) throw error;
      setSaved(data.updateUpcomingEpisodeSettings);
      setDraft(data.updateUpcomingEpisodeSettings);
      setGlobalStatus(t("settings.upcomingEpisodesSaved"), {
        level: "SUCCESS",
      });
    } catch (error) {
      setGlobalStatus(
        userFacingGraphQlErrorMessage(error, t("status.failedToUpdate"), t),
        { level: "ERROR" },
      );
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      id="settings-upcoming-episodes"
      className="mt-6 space-y-3 rounded-xl border border-border bg-card p-4 text-sm"
    >
      <p className="font-medium text-foreground">
        {t("settings.upcomingEpisodesTitle")}
      </p>
      <p className="text-xs text-muted-foreground">
        {t("settings.upcomingEpisodesHelp")}
      </p>
      <div className="flex flex-wrap items-end gap-3">
        <div>
          <Label
            htmlFor="settings-upcoming-episodes-time"
            className="mb-2 block"
          >
            {t("settings.upcomingEpisodesTime")}
          </Label>
          <TimePicker
            id="settings-upcoming-episodes-time"
            value={draft.dailyTimeLocal}
            disabled={saving}
            hourLabel={t("settings.autoBackupsHour")}
            minuteLabel={t("settings.autoBackupsMinute")}
            onChange={(dailyTimeLocal) =>
              setDraft({ ...draft, dailyTimeLocal })
            }
          />
        </div>
        <div className="w-64">
          <Label
            htmlFor="settings-upcoming-episodes-zone"
            className="mb-2 block"
          >
            {t("settings.upcomingEpisodesTimeZone")}
          </Label>
          <FilterableSelect
            id="settings-upcoming-episodes-zone"
            value={draft.timeZone}
            options={zones}
            disabled={saving}
            onValueChange={(timeZone) => setDraft({ ...draft, timeZone })}
          />
        </div>
        <label className="w-44">
          <Label className="mb-2 block">
            {t("settings.upcomingEpisodesDaysAhead")}
          </Label>
          <IntegerInput
            id="settings-upcoming-episodes-days"
            value={draft.daysAhead}
            disabled={saving}
            onValueChange={(days) =>
              setDraft({ ...draft, daysAhead: Math.min(days, MAX_DAYS_AHEAD) })
            }
          />
        </label>
        <Button
          id="settings-upcoming-episodes-save"
          type="button"
          disabled={saving || !changed}
          onClick={() => void save()}
        >
          {t("label.save")}
        </Button>
      </div>
    </div>
  );
}
