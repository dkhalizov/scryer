import * as React from "react";
import { useClient } from "urql";

import { seedingProfilesQuery } from "@/lib/graphql/queries";
import type { SeedingProfileOption } from "@/lib/types/seeding-profiles";

/**
 * Read-only seeding-profile list for the assignment dropdowns (indexer rows,
 * download-client routing entries). The editor surface owns writes; this hook
 * only supplies names for ids.
 */
export function useSeedingProfileOptions(): SeedingProfileOption[] {
  const client = useClient();
  const [options, setOptions] = React.useState<SeedingProfileOption[]>([]);

  React.useEffect(() => {
    // network-only: deleteSeedingProfile returns its own payload type, so the
    // document cache does not invalidate the list on delete.
    void client
      .query(seedingProfilesQuery, {}, { requestPolicy: "network-only" })
      .toPromise()
      .then((result) => {
        if (result.error) return;
        setOptions(
          (result.data?.seedingProfiles ?? []).map(
            (profile: { id: string; name: string }) => ({
              id: profile.id,
              name: profile.name,
            }),
          ),
        );
      });
  }, [client]);

  return options;
}
