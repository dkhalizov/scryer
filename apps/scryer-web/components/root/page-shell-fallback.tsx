import { useContext } from "react";
import { TranslateContext } from "@/lib/context/translate-context";
import { LoadingMark } from "@/components/common/loading-mark";

export function PageShellFallback() {
  const t = useContext(TranslateContext);
  return (
    <div className="flex min-h-screen items-center justify-center bg-fixed p-8 text-[var(--scry-body)] [background-image:var(--scry-shell-bg)]">
      <div className="flex items-center gap-3 rounded-lg border border-border bg-[var(--card)] p-4">
        <span className="flex h-9 w-9 items-center justify-center rounded-[9px] bg-[rgba(var(--scry-accent-rgb),0.14)] text-[var(--scry-accent-ring)]">
          <LoadingMark className="h-4 w-4" />
        </span>
        <span className="text-sm font-medium text-[var(--scry-muted)]">
          {t ? t("label.loading") : "…"}
        </span>
      </div>
    </div>
  );
}
