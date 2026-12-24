import type { Badge } from "@/components/ui/badge";
import type { useTranslate } from "@/lib/context/translate-context";
import type { LinkedAccount } from "@/lib/types/settings";
import type { ComponentProps } from "react";

export function linkedAccountStatus(
  account: LinkedAccount,
  t: ReturnType<typeof useTranslate>,
): { label: string; tone: ComponentProps<typeof Badge>["tone"] } {
  if (account.status === "DISABLED") {
    return {
      label: t("settings.externalAccountInviteStatusDisabled"),
      tone: "negative",
    };
  }
  if (account.lastLoginAt) {
    return {
      label: t("settings.externalAccountInviteStatusLoggedIn"),
      tone: "positive",
    };
  }
  if (account.status === "PENDING_CLAIM") {
    return {
      label: t("settings.externalAccountInviteStatusPending"),
      tone: "warning",
    };
  }
  return {
    label: t("settings.externalAccountInviteStatusActive"),
    tone: "neutral",
  };
}
