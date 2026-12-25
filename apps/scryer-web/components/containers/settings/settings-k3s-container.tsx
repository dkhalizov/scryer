import * as React from "react";
import { useClient } from "urql";
import { ConfirmDialog } from "@/components/common/confirm-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Input,
  integerInputProps,
  sanitizeDigits,
} from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { useTranslate } from "@/lib/context/translate-context";
import { userFacingGraphQlErrorMessage } from "@/lib/graphql/error-message";
import {
  restartScryerMutation,
  updateRuntimeTuningMutation,
} from "@/lib/graphql/mutations";
import { runtimeTuningQuery } from "@/lib/graphql/queries";
import { notifyBackendRestarting } from "@/lib/graphql/urql-client";
import type { LocaleCode } from "@/lib/i18n";
import type {
  ConfigValueSource,
  RuntimeTuning,
  RuntimeTuningEntry,
} from "@/lib/types/settings";
import {
  durationHint,
  groupRuntimeTuning,
  isRuntimeTuningDraftValid,
  isRuntimeTuningLocked,
  runtimeTuningChanges,
  runtimeTuningDraft,
  runtimeTuningText,
  runtimeTuningUnitKey,
  type RuntimeTuningDrafts,
} from "@/lib/utils/runtime-tuning";

const SOURCE_KEYS: Record<ConfigValueSource, string> = {
  ENVIRONMENT: "settings.k3s.locked",
  SETTINGS: "settings.publicUrlSourceSettings",
  DEFAULT: "settings.publicUrlSourceDefault",
};

function RuntimeTuningRow({
  entry,
  draft,
  disabled,
  uiLanguage,
  onChange,
}: {
  entry: RuntimeTuningEntry;
  draft: string;
  disabled: boolean;
  uiLanguage: LocaleCode;
  onChange: (draft: string) => void;
}) {
  const t = useTranslate();
  const id = React.useId();
  const text = runtimeTuningText(entry.key);
  const label = text ? t(text.labelKey) : entry.key;
  const locked = isRuntimeTuningLocked(entry);
  const boolean = entry.kind === "BOOLEAN";
  const unitKey = boolean ? null : runtimeTuningUnitKey(entry.key);
  const valid = locked || isRuntimeTuningDraftValid(entry, draft);
  // An empty field runs the default, so that is what the control stands for.
  const value = locked
    ? entry.runningValue
    : draft === ""
      ? entry.defaultValue
      : Number(draft);
  const readable = (amount: number) => {
    if (boolean) return t(amount === 0 ? "label.disabled" : "label.enabled");
    const hint = entry.key.endsWith("_seconds")
      ? durationHint(amount, uiLanguage)
      : null;
    return hint ? `${amount} (${hint})` : String(amount);
  };
  const hint =
    valid && entry.key.endsWith("_seconds")
      ? durationHint(value, uiLanguage)
      : null;

  return (
    <div className="flex flex-col gap-3 p-4 sm:flex-row sm:items-start sm:justify-between sm:gap-6">
      <div className="min-w-0 flex-1 space-y-1">
        <label
          htmlFor={id}
          className="block text-sm font-medium break-words text-[var(--scry-ink)]"
        >
          {label}
        </label>
        <div id={`${id}-help`} className="space-y-1">
          {text ? (
            <p className="max-w-[640px] text-sm text-[var(--scry-muted)]">
              {t(text.helpKey)}
            </p>
          ) : null}
          <p className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-[var(--scry-muted)]">
            <span>
              {t("settings.k3s.default", {
                value: readable(entry.defaultValue),
              })}
            </span>
            {boolean || locked ? null : (
              <span>
                {t("settings.k3s.range", {
                  minimum: entry.minimum,
                  maximum: entry.maximum,
                })}
              </span>
            )}
            <span>
              {t("settings.k3s.running", {
                value: readable(entry.runningValue),
              })}
            </span>
            <Badge tone={locked ? "info" : "neutral"}>
              {t(locked ? "settings.k3s.locked" : SOURCE_KEYS[entry.source])}
            </Badge>
          </p>
          {locked && entry.environmentVariable ? (
            <p className="text-xs text-[var(--scry-muted)]">
              {t("settings.k3s.variable")}{" "}
              <code className="font-mono break-all">
                {entry.environmentVariable}
              </code>
            </p>
          ) : null}
        </div>
      </div>
      <div className="space-y-1 sm:w-[220px]">
        <div className="flex min-h-10 items-center gap-2">
          {boolean ? (
            <Switch
              id={id}
              checked={value !== 0}
              disabled={disabled || locked}
              aria-describedby={`${id}-help`}
              onCheckedChange={(checked) => onChange(checked ? "1" : "0")}
            />
          ) : (
            <Input
              id={id}
              {...integerInputProps}
              className="w-28"
              value={locked ? String(entry.runningValue) : draft}
              placeholder={String(entry.defaultValue)}
              disabled={disabled || locked}
              aria-invalid={!valid}
              aria-describedby={valid ? `${id}-help` : `${id}-error ${id}-help`}
              onChange={(event) => onChange(sanitizeDigits(event.target.value))}
            />
          )}
          {unitKey ? (
            <span className="text-sm text-[var(--scry-muted)]">
              {t(unitKey)}
            </span>
          ) : null}
        </div>
        {hint ? (
          <p className="text-xs text-[var(--scry-muted)]">{`= ${hint}`}</p>
        ) : null}
        {valid ? null : (
          <p
            id={`${id}-error`}
            role="alert"
            className="text-xs text-[var(--scry-danger-text)]"
          >
            {t("settings.k3s.outOfRange", {
              minimum: entry.minimum,
              maximum: entry.maximum,
            })}
          </p>
        )}
        {!locked && draft !== "" ? (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={disabled}
            aria-label={t("settings.k3s.resetNamed", { name: label })}
            onClick={() => onChange("")}
          >
            {t("settings.k3s.reset")}
          </Button>
        ) : null}
      </div>
    </div>
  );
}

/** Operational settings that used to need an edit of the deployment. */
export function SettingsK3sContainer({
  uiLanguage,
}: {
  uiLanguage: LocaleCode;
}) {
  const client = useClient();
  const t = useTranslate();
  const [tuning, setTuning] = React.useState<RuntimeTuning | null>(null);
  const [drafts, setDrafts] = React.useState<RuntimeTuningDrafts>({});
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [restartError, setRestartError] = React.useState<string | null>(null);
  const [saved, setSaved] = React.useState(false);
  const [confirmingRestart, setConfirmingRestart] = React.useState(false);

  React.useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const result = await client
          .query<{ runtimeTuning: RuntimeTuning }>(
            runtimeTuningQuery,
            {},
            { requestPolicy: "network-only" },
          )
          .toPromise();
        if (result.error) throw result.error;
        if (!result.data) throw new Error(t("settings.k3s.loadError"));
        if (!cancelled) setTuning(result.data.runtimeTuning);
      } catch (cause) {
        if (!cancelled)
          setError(
            userFacingGraphQlErrorMessage(
              cause,
              t("settings.k3s.loadError"),
              t,
            ),
          );
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [client, t]);

  const changes = tuning ? runtimeTuningChanges(tuning.entries, drafts) : [];
  const changedKeys = new Set(changes.map((change) => change.key));
  const changesValid =
    tuning?.entries.every(
      (entry) =>
        !changedKeys.has(entry.key) ||
        isRuntimeTuningDraftValid(entry, runtimeTuningDraft(entry, drafts)),
    ) ?? false;

  async function save() {
    if (busy || changes.length === 0 || !changesValid) return;
    setBusy(true);
    setError(null);
    setSaved(false);
    try {
      const result = await client
        .mutation<{ updateRuntimeTuning: RuntimeTuning }>(
          updateRuntimeTuningMutation,
          { input: { entries: changes } },
        )
        .toPromise();
      if (result.error) throw result.error;
      if (!result.data) throw new Error(t("settings.k3s.saveError"));
      setTuning(result.data.updateRuntimeTuning);
      setDrafts({});
      setSaved(true);
    } catch (cause) {
      setError(
        userFacingGraphQlErrorMessage(cause, t("settings.k3s.saveError"), t),
      );
    } finally {
      setBusy(false);
    }
  }

  async function restart() {
    if (busy) return;
    setBusy(true);
    setRestartError(null);
    try {
      const result = await client
        .mutation<{ restartScryer: boolean }>(restartScryerMutation, {})
        .toPromise();
      if (result.error) throw result.error;
      if (!result.data?.restartScryer)
        throw new Error(t("settings.k3s.restartError"));
      // The app's restarting screen takes over and reloads this page once the
      // server answers its health check again.
      notifyBackendRestarting();
    } catch (cause) {
      setRestartError(
        userFacingGraphQlErrorMessage(cause, t("settings.k3s.restartError"), t),
      );
    } finally {
      setConfirmingRestart(false);
      setBusy(false);
    }
  }

  return (
    <div className="space-y-6" aria-busy={busy}>
      <p className="max-w-[640px] text-sm text-[var(--scry-muted)]">
        {t("settings.k3s.intro")}
      </p>
      {!tuning && !error ? <p role="status">{t("label.loading")}</p> : null}
      {tuning?.restartRequired ? (
        <div className="flex flex-col gap-3 rounded-md border border-[var(--scry-info-border)] bg-[var(--scry-info-bg)] p-3 text-sm text-[var(--scry-info-text)] sm:flex-row sm:items-center sm:justify-between">
          <div>
            <p role="status" className="font-medium">
              {t("settings.k3s.restartNeeded")}
            </p>
            <p>
              {t(
                tuning.restartSupported
                  ? "settings.k3s.restartNeededBody"
                  : "settings.k3s.restartManual",
              )}
            </p>
            {restartError ? (
              <p role="alert" className="text-[var(--scry-danger-text)]">
                {restartError}
              </p>
            ) : null}
          </div>
          {tuning.restartSupported ? (
            <Button disabled={busy} onClick={() => setConfirmingRestart(true)}>
              {t("settings.k3s.restart")}
            </Button>
          ) : null}
        </div>
      ) : null}
      {tuning ? (
        <form
          className="space-y-6"
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
        >
          {groupRuntimeTuning(tuning.entries).map((group) => (
            <section
              key={group.id}
              aria-labelledby={`settings-k3s-${group.id}`}
              className="overflow-hidden rounded-lg border border-[var(--scry-border)] bg-[var(--scry-surf)]"
            >
              <div className="border-b border-[var(--scry-border3)] px-4 py-3">
                <h2
                  id={`settings-k3s-${group.id}`}
                  className="text-[15px] font-semibold text-[var(--scry-ink2)]"
                >
                  {t(group.labelKey)}
                </h2>
              </div>
              <div className="divide-y divide-[var(--scry-line2)]">
                {group.entries.map((entry) => (
                  <RuntimeTuningRow
                    key={entry.key}
                    entry={entry}
                    draft={runtimeTuningDraft(entry, drafts)}
                    disabled={busy}
                    uiLanguage={uiLanguage}
                    onChange={(draft) => {
                      setDrafts((current) => ({
                        ...current,
                        [entry.key]: draft,
                      }));
                      setSaved(false);
                    }}
                  />
                ))}
              </div>
            </section>
          ))}
          <Button
            type="submit"
            disabled={busy || changes.length === 0 || !changesValid}
          >
            {t(busy ? "label.saving" : "label.save")}
          </Button>
        </form>
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-[var(--scry-danger-text)]">
          {error}
        </p>
      ) : null}
      {saved ? (
        <p role="status" className="text-sm text-[var(--scry-success-text)]">
          {t(
            tuning?.restartRequired
              ? "settings.k3s.savedRestart"
              : "settings.k3s.saved",
          )}
        </p>
      ) : null}
      <ConfirmDialog
        open={confirmingRestart}
        title={t("settings.k3s.restartConfirmTitle")}
        description={[
          t("settings.k3s.restartConfirmBody"),
          ...(changes.length > 0 ? [t("settings.k3s.restartUnsaved")] : []),
        ].join(" ")}
        confirmLabel={t("settings.k3s.restart")}
        cancelLabel={t("label.cancel")}
        confirmButtonVariant="default"
        isBusy={busy}
        onConfirm={restart}
        onCancel={() => setConfirmingRestart(false)}
      />
    </div>
  );
}
