import type { JobRun } from "@/lib/types/jobs";

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export type HealthCheckIssue = {
  source: string;
  status: string;
  message: string;
};

export function parseHealthCheckIssues(run: JobRun): HealthCheckIssue[] {
  if (run.jobKey !== "HEALTH_CHECKS" || !run.summaryJson) {
    return [];
  }

  try {
    const parsed = run.summaryJson;
    if (!isRecord(parsed) || !Array.isArray(parsed.checks)) {
      return [];
    }

    return parsed.checks.flatMap((check) => {
      if (
        !isRecord(check) ||
        typeof check.source !== "string" ||
        typeof check.status !== "string" ||
        typeof check.message !== "string" ||
        check.status === "ok"
      ) {
        return [];
      }

      return [
        {
          source: check.source,
          status: check.status,
          message: check.message,
        },
      ];
    });
  } catch {
    return [];
  }
}

export function formatHealthCheckSource(source: string): string {
  const withSpaces = source.replace(/([a-z0-9])([A-Z])/g, "$1 $2").trim();
  return withSpaces.length > 0 ? withSpaces : source;
}

export function healthCheckStatusTone(status: string): string {
  switch (status) {
    case "error":
      return "text-[var(--scry-danger-text-soft)]";
    case "warning":
      return "text-[var(--scry-warning-text)]";
    case "ok":
      return "text-[var(--scry-success-text-soft)]";
    default:
      return "text-muted-foreground";
  }
}
