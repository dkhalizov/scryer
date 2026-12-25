import * as React from "react";
import { useClient } from "urql";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { useTranslate } from "@/lib/context/translate-context";
import { useGlobalStatus } from "@/lib/context/global-status-context";
import { getRuntimeBasePath } from "@/lib/runtime-config";
import {
  listProviderAppsQuery,
  updateListProviderAppMutation,
} from "@/lib/graphql/list-accounts";
import { useListsReactiveRefresh } from "@/lib/hooks/use-lists-reactive-refresh";
import { listErrorMessage } from "@/lib/utils/list-error-message";
import { listProviderAppsChanged } from "@/lib/utils/lists";
import type { ListProviderApp, ListProviderManifest } from "@/lib/types/lists";

import { ProviderTile } from "./provider-tile";

const APP_PROVIDERS = ["trakt", "anilist", "mal"];

export function ProviderAppsPanel({
  providers,
}: {
  /** Null until they are read. */
  providers: ListProviderManifest[] | null;
}) {
  const client = useClient();
  const t = useTranslate();
  const [apps, setApps] = React.useState<ListProviderApp[] | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [retry, setRetry] = React.useState(0);
  React.useEffect(() => {
    let cancelled = false;
    void client
      .query(listProviderAppsQuery, {}, { requestPolicy: "network-only" })
      .toPromise()
      .then((result) => {
        if (cancelled) return;
        setError(
          result.error
            ? listErrorMessage(result.error, t, t("status.failedToLoad"))
            : null,
        );
        if (!result.error) setApps(result.data?.listProviderApps ?? []);
      });
    return () => {
      cancelled = true;
    };
  }, [client, retry, t]);
  // An app saved in another session is read again here.
  useListsReactiveRefresh(listProviderAppsChanged, () =>
    setRetry((value) => value + 1),
  );
  // An app that is already set up stays reachable without its plugin.
  const shownApps =
    providers &&
    apps?.filter(
      (app) =>
        APP_PROVIDERS.includes(app.provider) &&
        (app.clientId ||
          providers.some((entry) => entry.providerType === app.provider)),
    );
  return (
    <section id="lists-provider-apps" className="space-y-4">
      <h2 className="font-display text-[17px] font-bold text-[var(--scry-ink)]">
        {t("lists.providerApps.heading")}
      </h2>
      <p className="text-sm text-muted-foreground">
        {t("lists.providerApps.copy")}
      </p>
      {error ? (
        <div role="alert" className="space-y-2">
          <p className="text-sm text-[var(--scry-danger-text)]">{error}</p>
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => setRetry((value) => value + 1)}
          >
            {t("lists.action.retry")}
          </Button>
        </div>
      ) : null}
      {apps === null && !error ? (
        <p role="status" className="text-sm text-muted-foreground">
          {t("label.loading")}
        </p>
      ) : null}
      {shownApps?.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          {t("lists.providerApps.empty")}
        </p>
      ) : null}
      {shownApps?.map((app) => (
        // Keyed by what is saved, so a form shows an app changed elsewhere instead of saving over it.
        <ProviderAppForm
          key={[app.provider, app.enabled, app.clientId, app.redirectUri].join(
            "\n",
          )}
          app={app}
          onSaved={(saved) => {
            setApps(
              (current) =>
                current?.map((entry) =>
                  entry.provider === saved.provider ? saved : entry,
                ) ?? null,
            );
          }}
        />
      ))}
    </section>
  );
}

function ProviderAppForm({
  app,
  onSaved,
}: {
  app: ListProviderApp;
  onSaved: (app: ListProviderApp) => void;
}) {
  const client = useClient();
  const t = useTranslate();
  const setGlobalStatus = useGlobalStatus();
  const [clientId, setClientId] = React.useState(app.clientId ?? "");
  const [clientSecret, setClientSecret] = React.useState("");
  const callbackUri = `${window.location.origin}${getRuntimeBasePath().replace(/\/$/, "")}/lists/oauth/callback`;
  const [redirectUri, setRedirectUri] = React.useState(
    app.redirectUri ?? callbackUri,
  );
  const [enabled, setEnabled] = React.useState(app.enabled);
  const [saving, setSaving] = React.useState(false);
  const name =
    app.provider === "mal"
      ? "MyAnimeList"
      : app.provider === "anilist"
        ? "AniList"
        : "Trakt";
  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    setSaving(true);
    try {
      const result = await client
        .mutation(updateListProviderAppMutation, {
          provider: app.provider,
          clientId: clientId.trim() || null,
          clientSecret: clientSecret || null,
          redirectUri: redirectUri.trim() || null,
          enabled,
        })
        .toPromise();
      if (result.error) throw result.error;
      onSaved(result.data.updateListProviderApp);
      setClientSecret("");
      setGlobalStatus(t("lists.providerSettings.saved"), { level: "SUCCESS" });
    } catch (reason) {
      setGlobalStatus(listErrorMessage(reason, t, t("status.failedToUpdate")), {
        level: "ERROR",
      });
    } finally {
      setSaving(false);
    }
  };
  return (
    <form
      onSubmit={(event) => void submit(event)}
      className="space-y-3 rounded-[12px] border border-[var(--scry-border3)] bg-[var(--scry-surf)] p-4"
    >
      <div className="flex items-center gap-3">
        <ProviderTile
          provider={{ providerType: app.provider, name, tile: null }}
        />
        <h3 className="font-semibold">{name}</h3>
      </div>
      <div className="flex items-center gap-2">
        <Switch
          id={`provider-app-${app.provider}-enabled`}
          checked={enabled}
          aria-expanded={enabled}
          aria-controls={
            enabled ? `provider-app-${app.provider}-fields` : undefined
          }
          onCheckedChange={setEnabled}
        />
        <label
          htmlFor={`provider-app-${app.provider}-enabled`}
          className="text-sm"
        >
          {t("lists.providerApps.useOwn")}
        </label>
      </div>
      {/* The app's details are only asked for once the instance is to use its own app. */}
      {enabled ? (
        <div id={`provider-app-${app.provider}-fields`} className="space-y-3">
          <label className="block space-y-1">
            <span className="text-sm font-medium">
              {t("lists.providerApps.clientId")}
            </span>
            <Input
              value={clientId}
              autoComplete="off"
              onChange={(event) => setClientId(event.target.value)}
            />
          </label>
          <label className="block space-y-1">
            <span className="text-sm font-medium">
              {t("lists.providerApps.clientSecret")}
            </span>
            <Input
              type="password"
              ignorePasswordManagers
              value={clientSecret}
              placeholder={
                app.clientSecretSet
                  ? t("lists.providerSettings.secretPlaceholder")
                  : undefined
              }
              onChange={(event) => setClientSecret(event.target.value)}
            />
            {app.provider === "trakt" ? (
              <span className="block text-sm text-muted-foreground">
                {t("lists.providerApps.traktSecretHint")}
              </span>
            ) : null}
          </label>
          <label className="block space-y-1">
            <span className="text-sm font-medium">
              {t("lists.providerApps.redirectUri")}
            </span>
            <Input
              value={redirectUri}
              inputMode="url"
              autoComplete="off"
              onChange={(event) => setRedirectUri(event.target.value)}
            />
          </label>
          <p className="text-sm text-muted-foreground">
            {t("lists.providerApps.redirectHelp")}
          </p>
          <code className="block select-all break-all text-sm">
            {callbackUri}
          </code>
        </div>
      ) : null}
      {enabled || app.enabled ? (
        <Button
          type="submit"
          disabled={
            saving || (enabled && (!clientId.trim() || !redirectUri.trim()))
          }
        >
          {t("label.save")}
        </Button>
      ) : null}
    </form>
  );
}
