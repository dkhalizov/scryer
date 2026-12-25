import { useEffect } from "react";
import { useQuery } from "urql";

import { downloadClientHealthQuery } from "@/lib/graphql/queries";
import { useAuth } from "@/lib/hooks/use-auth";
import { APP_PERMISSIONS, hasAnyAppPermission } from "@/lib/utils/permissions";

const REFRESH_MS = 60_000;

/**
 * Names of the enabled download clients whose last calls failed. While one is
 * not answering, "nothing is downloading" only means Scryer cannot see it.
 * Empty for people who may not read the client settings.
 */
export function useUnansweredClients(): string[] {
  const { user } = useAuth();
  const pause = !hasAnyAppPermission(user, [
    APP_PERMISSIONS.manageSystemSettings,
    APP_PERMISSIONS.manageCatalogSettings,
  ]);
  const [result, refetch] = useQuery<{
    downloadClientConfigs: {
      id: string;
      name: string;
      isEnabled: boolean;
      escalationLevel: number;
    }[];
  }>({
    query: downloadClientHealthQuery,
    pause,
    requestPolicy: "cache-and-network",
  });
  useEffect(() => {
    if (pause) return;
    const timer = window.setInterval(() => {
      if (!document.hidden) refetch({ requestPolicy: "network-only" });
    }, REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [pause, refetch]);
  return (result.data?.downloadClientConfigs ?? [])
    .filter((client) => client.isEnabled && client.escalationLevel > 0)
    .map((client) => client.name);
}
