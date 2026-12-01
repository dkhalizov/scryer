import { useTranslate } from "@/lib/context/translate-context";
import { LoadingMark } from "@/components/common/loading-mark";

export function ViewLoadingFallback() {
  const t = useTranslate();
  return (
    <div
      className="flex min-h-[18rem] items-center justify-center px-6 py-12 text-[var(--scry-body)]"
      role="status"
      aria-live="polite"
    >
      <div className="flex items-center gap-2 text-sm font-medium text-[var(--scry-muted)]">
        <LoadingMark className="h-4 w-4" />
        {t("uiText.loadingView")}
      </div>
    </div>
  );
}
