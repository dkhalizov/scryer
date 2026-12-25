import type { ComponentProps } from "react";
import { useQuery } from "urql";
import { Badge } from "@/components/ui/badge";
import { useTranslate } from "@/lib/context/translate-context";
import { acquisitionSettingsQuery } from "@/lib/graphql/queries";
import { useSessionUser } from "@/lib/hooks/use-auth";
import { APP_PERMISSIONS, hasAppPermission } from "@/lib/utils/permissions";
import type { ConvergenceState, RecencyLane } from "@/lib/types";

// The UI shows convergence STATE, not a search cadence. One badge
// shared by the Missing/Upgrades tables and the title overviews.
export function ConvergenceBadge({
  state,
  indexersCovered,
  indexersRouted,
  recencyLane,
}: {
  state: ConvergenceState;
  indexersCovered: number;
  indexersRouted: number;
  recencyLane?: RecencyLane;
}) {
  const t = useTranslate();
  const sessionUser = useSessionUser();
  // fork (P139): with the switch off no state below comes true. A user who may
  // not read the setting keeps the stored state.
  const [{ data }] = useQuery<{ acquisitionSettings?: { enabled: boolean } }>({
    query: acquisitionSettingsQuery,
    pause: !hasAppPermission(
      sessionUser,
      APP_PERMISSIONS.manageCatalogSettings,
    ),
  });
  if (data?.acquisitionSettings?.enabled === false) {
    return (
      <Badge tone="neutral" data-ui="wanted-convergence-badge">
        {t("wanted.convergence.acquisitionOff")}
      </Badge>
    );
  }

  let tone: ComponentProps<typeof Badge>["tone"];
  let label: string;
  let hint: string | undefined;
  switch (state) {
    case "SEARCHING":
      tone = "info";
      label = t("wanted.convergence.searching", {
        covered: indexersCovered,
        routed: indexersRouted,
      });
      break;
    case "CONVERGED":
      // Nothing was searched and nothing will be: a setup problem.
      if (indexersRouted === 0) {
        tone = "warning";
        label = t("wanted.convergence.noIndexer");
        hint = t("wanted.convergence.noIndexerHint");
        break;
      }
      tone = "positive";
      label = t("wanted.convergence.converged");
      // Watched without every indexer searched: an upgrade the background
      // search is set to leave to RSS.
      hint =
        indexersCovered < indexersRouted
          ? t("wanted.convergence.rssOnlyHint")
          : t("wanted.convergence.convergedHint");
      break;
    case "DEFERRED":
      tone = "warning";
      label = t("wanted.convergence.deferred");
      hint = t("wanted.convergence.deferredHint");
      break;
    default:
      tone = recencyLane === "HOT" ? "info" : "neutral";
      label =
        recencyLane === "HOT"
          ? t("wanted.convergence.queuedHot")
          : t("wanted.convergence.queuedCold");
      break;
  }

  return (
    <Badge
      tone={tone}
      title={hint}
      data-ui="wanted-convergence-badge"
      data-convergence-state={state}
    >
      {label}
    </Badge>
  );
}
