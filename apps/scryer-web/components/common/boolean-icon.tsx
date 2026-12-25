import { Check, X } from "lucide-react";

import { ActionTooltip } from "@/components/ui/tooltip";
import { useTranslate } from "@/lib/context/translate-context";

type RenderBooleanIconProps = {
  value: boolean;
  label: string;
};

export function RenderBooleanIcon({ value, label }: RenderBooleanIconProps) {
  const t = useTranslate();
  const text = `${label}: ${value ? t("label.yes") : t("label.no")}`;
  return (
    <ActionTooltip content={text}>
      <span
        role="img"
        className="inline-flex h-5 w-5 shrink-0 items-center justify-center"
        aria-label={text}
      >
        {value ? (
          <Check className="h-4 w-4 text-[var(--scry-success-text-soft)]" />
        ) : (
          <X className="h-4 w-4 text-[var(--scry-danger-text)]" />
        )}
      </span>
    </ActionTooltip>
  );
}
