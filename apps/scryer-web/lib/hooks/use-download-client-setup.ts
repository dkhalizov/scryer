import { userFacingGraphQlErrorMessage } from "../graphql/error-message.ts";
import { pluginErrorMessage } from "../utils/plugin-error-message.ts";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Client } from "urql";

import {
  createDownloadClientMutation,
  testDownloadClientConnectionMutation,
  updateDownloadClientMutation,
} from "@/lib/graphql/mutations";
import { libraryDownloadClientsQuery } from "@/lib/graphql/queries";
import {
  DEFAULT_DOWNLOAD_CLIENT_DRAFT,
  DEFAULT_PORT_FOR_CLIENT_TYPE,
} from "@/lib/constants/download-clients";
import {
  buildDownloadClientConfigValues,
  buildDownloadClientDraftFromRecord,
  buildDownloadClientTypeOptions,
  defaultDownloadClientConfigValuesForFields,
  ensureDownloadClientTypeOption,
  isHostlessDownloadClientType,
  normalizeDownloadClientType,
} from "@/lib/utils/download-clients";
import type { LocalPathStyle } from "@/lib/utils/local-path-style";
import { buildDownloadClientConnectionTestInput } from "@/lib/utils/settings-mutation-inputs";
import type {
  DownloadClientDraft,
  DownloadClientRecord,
  DownloadClientTypeOption,
} from "@/lib/types/download-clients";

interface UseDownloadClientSetupArgs {
  client: Client;
  t: NonNullable<Parameters<typeof userFacingGraphQlErrorMessage>[2]>;
}

type SavedClient = Pick<
  DownloadClientRecord,
  "id" | "name" | "storedSecretKeys"
>;

const NO_STORED_SECRETS: string[] = [];

export function useDownloadClientSetup({
  client,
  t,
}: UseDownloadClientSetupArgs) {
  // ── Step 4 (fresh): Download Client ─────────────────────────────────
  const [dcDraft, setDcDraft] = useState<DownloadClientDraft>({
    ...DEFAULT_DOWNLOAD_CLIENT_DRAFT,
  });
  const [dcTypeOptions, setDcTypeOptions] = useState<
    DownloadClientTypeOption[]
  >(() =>
    buildDownloadClientTypeOptions([]).filter(
      (option) => !isHostlessDownloadClientType(option.value),
    ),
  );
  const [dcLocalPathStyle, setDcLocalPathStyle] = useState<
    LocalPathStyle | undefined
  >(undefined);
  const [dcTesting, setDcTesting] = useState(false);
  const [dcTestResult, setDcTestResult] = useState<"success" | "failed" | null>(
    null,
  );
  const [dcSaving, setDcSaving] = useState(false);
  const [dcSaved, setDcSaved] = useState(false);
  const [dcError, setDcError] = useState<string | null>(null);

  // The saved client this form edits; null while it describes a new one.
  const [dcClient, setDcClient] = useState<SavedClient | null>(null);
  // A client that already has the entered name but was not loaded here.
  const [dcReplaceTarget, setDcReplaceTarget] = useState<SavedClient | null>(
    null,
  );
  const dcTouched = useRef(false);

  const loadClients = useCallback(async () => {
    const { data, error } = await client
      .query(libraryDownloadClientsQuery, {}, { requestPolicy: "network-only" })
      .toPromise();
    if (error) throw error;
    return (data?.downloadClientConfigs ?? []) as DownloadClientRecord[];
  }, [client]);

  useEffect(() => {
    let cancelled = false;
    loadClients()
      .then((records) => {
        if (cancelled || dcTouched.current) return;
        const editable = records.filter(
          (record) => !isHostlessDownloadClientType(record.clientType),
        );
        const saved =
          editable.find((record) => record.isEnabled) ?? editable[0];
        if (!saved) return;
        setDcClient(saved);
        setDcDraft(buildDownloadClientDraftFromRecord(saved));
        setDcSaved(true);
      })
      // The form then describes a new client; saving checks the names again.
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [loadClients]);

  useEffect(() => {
    if (dcTouched.current || dcClient) return;
    // Most setups here use qBittorrent; it is a plugin, so it may be absent.
    const preferred =
      dcTypeOptions.find((option) => option.value === "qbittorrent") ??
      dcTypeOptions.find(
        (option) => option.value === DEFAULT_DOWNLOAD_CLIENT_DRAFT.clientType,
      ) ??
      dcTypeOptions[0];
    if (!preferred) return;
    setDcDraft({
      ...DEFAULT_DOWNLOAD_CLIENT_DRAFT,
      clientType: preferred.value,
      name: preferred.label,
      port: DEFAULT_PORT_FOR_CLIENT_TYPE[preferred.value] ?? "8080",
      configValues: defaultDownloadClientConfigValuesForFields(
        preferred.configFields ?? [],
      ),
    });
  }, [dcClient, dcTypeOptions]);

  const availableDcTypeOptions = ensureDownloadClientTypeOption(
    dcTypeOptions,
    dcDraft.clientType,
  );
  const selectedDcConfigFields = useMemo(
    () =>
      dcTypeOptions.find(
        (option) =>
          option.value === normalizeDownloadClientType(dcDraft.clientType),
      )?.configFields ?? [],
    [dcDraft.clientType, dcTypeOptions],
  );

  useEffect(() => {
    // A saved client keeps what it has: an empty default for a stored secret
    // would read as a request to clear it.
    if (dcClient || selectedDcConfigFields.length === 0) {
      return;
    }
    setDcDraft((current) => {
      const defaults = defaultDownloadClientConfigValuesForFields(
        selectedDcConfigFields,
      );
      const missingDefaults = Object.entries(defaults).filter(
        ([key]) => current.configValues[key] === undefined,
      );
      if (missingDefaults.length === 0) {
        return current;
      }
      return {
        ...current,
        configValues: {
          ...defaults,
          ...current.configValues,
        },
      };
    });
  }, [dcClient, selectedDcConfigFields]);

  const handleDcDraftChange = useCallback(
    (updates: Partial<DownloadClientDraft>) => {
      const next = { ...dcDraft, ...updates };
      if (updates.clientType && updates.clientType !== dcDraft.clientType) {
        const nextClientType = updates.clientType;
        const prevDefault =
          DEFAULT_PORT_FOR_CLIENT_TYPE[dcDraft.clientType] ?? "8080";
        if (dcDraft.port === "" || dcDraft.port === prevDefault) {
          next.port = DEFAULT_PORT_FOR_CLIENT_TYPE[nextClientType] ?? "8080";
        }
        const nextFields =
          dcTypeOptions.find(
            (option) =>
              option.value === normalizeDownloadClientType(nextClientType),
          )?.configFields ?? [];
        next.configValues =
          defaultDownloadClientConfigValuesForFields(nextFields);
        const labelOf = (type: string) =>
          availableDcTypeOptions.find(
            (option) => option.value === normalizeDownloadClientType(type),
          )?.label ?? type;
        if (
          !dcDraft.name.trim() ||
          dcDraft.name === labelOf(dcDraft.clientType)
        ) {
          next.name = labelOf(nextClientType);
        }
        // Another type is another client, not a change to the saved one.
        setDcClient(null);
      }

      const hasChanged = (
        Object.keys(next) as Array<keyof DownloadClientDraft>
      ).some((key) => next[key] !== dcDraft[key]);

      if (!hasChanged) {
        return;
      }

      dcTouched.current = true;
      setDcDraft(next);
      setDcSaved(false);
      setDcTestResult(null);
      setDcError(null);
    },
    [availableDcTypeOptions, dcDraft, dcTypeOptions],
  );

  const buildConfig = useCallback(
    () =>
      buildDownloadClientConfigValues(
        dcDraft,
        selectedDcConfigFields,
        new Set(dcClient?.storedSecretKeys ?? []),
      ),
    [dcClient, dcDraft, selectedDcConfigFields],
  );

  // ── Download client test ────────────────────────────────────────────
  // Resolves to whether the client answered.
  const testDownloadClient = useCallback(async () => {
    setDcTesting(true);
    setDcTestResult(null);
    setDcError(null);
    try {
      const { data, error } = await client
        .mutation(testDownloadClientConnectionMutation, {
          input: buildDownloadClientConnectionTestInput(
            dcClient?.id ?? null,
            dcDraft.clientType,
            buildConfig(),
            dcDraft.proxyConfigId,
          ),
        })
        .toPromise();
      if (error) throw error;
      const result = data?.testDownloadClientConnection;
      if (result?.status !== "ok") {
        throw new Error(result?.message ?? "");
      }
      setDcTestResult("success");
      return true;
    } catch (err) {
      setDcTestResult("failed");
      setDcError(
        pluginErrorMessage(err, t, t("error.fallback.connectionTestFailed")),
      );
      return false;
    } finally {
      setDcTesting(false);
    }
  }, [
    buildConfig,
    client,
    dcClient,
    dcDraft.clientType,
    dcDraft.proxyConfigId,
    t,
  ]);

  // ── Download client save ────────────────────────────────────────────
  // `replace` is a saved client the user agreed to overwrite.
  const saveDownloadClient = useCallback(
    async (replace: SavedClient | null = null) => {
      setDcSaving(true);
      setDcError(null);
      const name = dcDraft.name.trim();
      const target = replace ?? dcClient;
      const input = {
        name,
        clientType: dcDraft.clientType,
        config: buildConfig(),
        isEnabled: dcDraft.isEnabled,
      };
      try {
        const sameName = (await loadClients()).find(
          (record) =>
            record.id !== target?.id &&
            record.name.trim().toLowerCase() === name.toLowerCase(),
        );
        if (sameName) {
          // A client loaded into the form is being renamed; one that is not is
          // only overwritten after asking.
          if (target) setDcError(t("status.nameTaken", { name }));
          else setDcReplaceTarget(sameName);
          return;
        }

        if (target) {
          const { error } = await client
            .mutation(updateDownloadClientMutation, {
              input: { id: target.id, ...input },
            })
            .toPromise();
          if (error) throw error;
          setDcClient(target);
        } else {
          const { data, error } = await client
            .mutation(createDownloadClientMutation, { input })
            .toPromise();
          if (error) throw error;
          setDcClient(data?.createDownloadClientConfig ?? null);
        }
        setDcSaved(true);
      } catch (err) {
        setDcError(
          userFacingGraphQlErrorMessage(
            err,
            t("error.fallback.failedToSave"),
            t,
          ),
        );
      } finally {
        setDcSaving(false);
      }
    },
    [buildConfig, client, dcClient, dcDraft, loadClients, t],
  );

  const handleDcTestAndSave = useCallback(async () => {
    if (await testDownloadClient()) await saveDownloadClient();
  }, [saveDownloadClient, testDownloadClient]);

  const confirmDcReplace = useCallback(async () => {
    await saveDownloadClient(dcReplaceTarget);
    setDcReplaceTarget(null);
  }, [dcReplaceTarget, saveDownloadClient]);

  const cancelDcReplace = useCallback(() => setDcReplaceTarget(null), []);

  return {
    dcDraft,
    dcLocalPathStyle,
    setDcLocalPathStyle,
    setDcTypeOptions,
    availableDcTypeOptions,
    selectedDcConfigFields,
    dcTesting,
    dcTestResult,
    dcSaving,
    dcSaved,
    dcError,
    dcStoredSecretKeys: dcClient?.storedSecretKeys ?? NO_STORED_SECRETS,
    dcReplaceTarget,
    confirmDcReplace,
    cancelDcReplace,
    handleDcDraftChange,
    testDownloadClient,
    handleDcTestAndSave,
  };
}
