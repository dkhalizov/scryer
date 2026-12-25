import { Progress } from "@/components/ui/progress";
import { cn } from "@/lib/utils";

export function ActivityProgressBar({
  percent,
  remainingLabel,
  colorClass,
  compact = false,
  indeterminate = false,
  hideLabel = false,
  ariaLabel,
}: {
  percent: number;
  remainingLabel: string | null;
  colorClass: string;
  compact?: boolean;
  indeterminate?: boolean;
  hideLabel?: boolean;
  ariaLabel?: string;
}) {
  return (
    <div>
      {hideLabel ? null : (
        <div className="mb-1 flex items-center justify-between text-xs">
          <p className="font-semibold tabular-nums text-foreground">
            {indeterminate ? "\u2014" : `${percent}%`}
          </p>
          <p className="text-muted-foreground">{remainingLabel ?? "\u2014"}</p>
        </div>
      )}
      <Progress
        value={percent}
        indeterminate={indeterminate}
        aria-label={ariaLabel}
        className={cn("h-2.5 bg-muted/90", compact && "h-1.5")}
        indicatorClassName={colorClass}
      />
    </div>
  );
}
