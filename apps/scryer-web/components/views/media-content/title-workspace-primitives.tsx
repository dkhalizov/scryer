import * as React from "react";
import { Check, X } from "lucide-react";
import { cn } from "@/lib/utils";

import { TitlePosterSlot } from "@/components/title-poster-slot";
import { ActionTooltip } from "@/components/ui/tooltip";
import { selectPosterVariantUrl } from "@/lib/utils/poster-images";
import { LoadingMark } from "@/components/common/loading-mark";

export function TitleWorkspaceHero({
  backgroundUrl,
  closeLabel,
  onClose,
  leadingAction,
  headerActions,
  children,
}: {
  backgroundUrl?: string | null;
  closeLabel: string;
  onClose: () => void;
  /** Sits in the top left corner, opposite the close button. */
  leadingAction?: React.ReactNode;
  headerActions?: React.ReactNode;
  children: React.ReactNode;
}) {
  const [failedBackgroundUrl, setFailedBackgroundUrl] = React.useState<
    string | null
  >(null);
  React.useEffect(() => {
    setFailedBackgroundUrl(null);
  }, [backgroundUrl]);
  const displayedBackgroundUrl =
    failedBackgroundUrl === backgroundUrl ? null : backgroundUrl;
  return (
    <section className="relative mb-3 overflow-hidden bg-[var(--scry-bg)]">
      {displayedBackgroundUrl ? (
        <img
          src={displayedBackgroundUrl}
          alt=""
          aria-hidden="true"
          className="absolute inset-0 h-full w-full object-cover opacity-45 saturate-90"
          loading="lazy"
          decoding="async"
          onError={() => setFailedBackgroundUrl(displayedBackgroundUrl)}
        />
      ) : null}
      <div className="absolute inset-0 bg-[color-mix(in_srgb,var(--scry-bg)_72%,transparent)]" />
      <div className="pointer-events-none absolute inset-x-2.5 top-2.5 z-10 flex items-center justify-between gap-1.5">
        {leadingAction ? (
          <div className="pointer-events-auto">{leadingAction}</div>
        ) : null}
        <div className="pointer-events-auto ml-auto flex items-center gap-1.5">
          {headerActions}
          <ActionTooltip content={closeLabel}>
            <button
              type="button"
              aria-label={closeLabel}
              className="flex size-8 items-center justify-center rounded-md border border-[var(--scry-border2)] bg-background text-foreground transition hover:bg-[var(--scry-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              onClick={onClose}
            >
              <X className="h-4 w-4" />
            </button>
          </ActionTooltip>
        </div>
      </div>
      <div className="relative flex flex-col gap-4 p-[18px] sm:flex-row">
        {children}
      </div>
    </section>
  );
}

export function TitleWorkspacePosterFrame({
  belowLeadingAction = false,
  children,
}: {
  /** Drops the poster clear of the hero's leading action once they share a column. */
  belowLeadingAction?: boolean;
  children: React.ReactNode;
}) {
  return (
    <div
      className={cn(
        "relative mx-auto h-[300px] w-[200px] shrink-0 overflow-hidden rounded-lg bg-[var(--scry-inset)] sm:mx-0",
        belowLeadingAction && "sm:mt-7",
      )}
    >
      {children}
    </div>
  );
}

export function TitleWorkspaceActionGrid({
  id,
  columns = 7,
  children,
}: {
  id?: string;
  /** How many actions the grid holds: six sit in two rows of three on phones. */
  columns?: 6 | 7;
  children: React.ReactNode;
}) {
  return (
    <div
      id={id}
      className={cn(
        "mb-3 grid grid-cols-12 overflow-hidden rounded-lg border border-[var(--scry-border)] bg-[var(--scry-border)] [gap:1px]",
        columns === 6
          ? "[&>*]:col-span-4 sm:grid-cols-6 sm:[&>*]:col-span-1"
          : "[&>*:nth-child(-n+4)]:col-span-3 [&>*:nth-child(n+5)]:col-span-4 sm:grid-cols-7 sm:[&>*:nth-child(-n+4)]:col-span-1 sm:[&>*:nth-child(n+5)]:col-span-1",
      )}
    >
      {children}
    </div>
  );
}

export function TitleWorkspaceActionButton({
  id,
  icon: Icon,
  label,
  loading = false,
  destructive = false,
  active = false,
  pressed,
  disabled = false,
  expanded,
  controlsId,
  onClick,
}: {
  id?: string;
  icon: React.ComponentType<{ className?: string }>;
  label: string;
  loading?: boolean;
  destructive?: boolean;
  active?: boolean;
  pressed?: boolean;
  disabled?: boolean;
  expanded?: boolean;
  controlsId?: string;
  onClick: () => void;
}) {
  const actionDisabled = disabled || loading;

  return (
    <button
      id={id}
      type="button"
      aria-label={label}
      aria-pressed={pressed}
      aria-expanded={expanded}
      aria-controls={controlsId}
      className={cn(
        "flex min-h-[96px] min-w-0 flex-col items-center justify-center gap-2 bg-[var(--scry-card2)] px-2 py-3 text-[var(--scry-muted2)] transition hover:bg-[var(--scry-hover)] hover:text-[var(--scry-ink2)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--scry-focus)] disabled:cursor-not-allowed disabled:opacity-55",
        active &&
          "bg-[var(--scry-nav-active-bg)] text-[var(--scry-ink)] [&>svg]:text-[var(--scry-accent-text)]",
        destructive && "text-destructive hover:text-destructive",
      )}
      disabled={actionDisabled}
      onClick={onClick}
    >
      {loading ? (
        <LoadingMark className="size-6" />
      ) : (
        <Icon className="size-6" />
      )}
      <span className="truncate text-center text-[12px] font-semibold">
        {label}
      </span>
    </button>
  );
}

export function TitleWorkspaceSectionCard({
  children,
  className,
}: {
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <section
      className={cn(
        "rounded-lg border border-[var(--scry-border)] bg-[var(--scry-card2)] p-4",
        className,
      )}
    >
      {children}
    </section>
  );
}

export function TitleWorkspaceHeaderLink({
  icon: Icon,
  label,
  onClick,
}: {
  icon: React.ComponentType<{ className?: string }>;
  label: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-semibold text-[var(--scry-muted2)] transition hover:bg-[var(--scry-hover)] hover:text-[var(--scry-ink)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--scry-focus)]"
      onClick={onClick}
    >
      <span>{label}</span>
      <Icon className="h-[13px] w-[13px]" />
    </button>
  );
}

export function TitleWorkspaceSectionHeader({
  icon: Icon,
  title,
  action,
}: {
  icon: React.ComponentType<{ className?: string }>;
  title: React.ReactNode;
  action?: React.ReactNode;
}) {
  return (
    <div className="mb-3.5 flex min-w-0 items-center justify-between gap-3">
      <div className="flex min-w-0 items-center gap-2.5">
        <Icon className="h-4 w-4 shrink-0 text-[var(--scry-accent-text)]" />
        <h3 className="truncate text-[18px] font-semibold text-[var(--scry-ink2)]">
          {title}
        </h3>
      </div>
      {action ? <div className="shrink-0">{action}</div> : null}
    </div>
  );
}

type TitleBulkPosterStackItem = {
  id: string;
  name: string;
  posterUrl?: string | null;
  metadataFetchedAt?: string | null;
  createdAt?: string | null;
};

const TITLE_BULK_POSTER_STACK_SLOTS = [
  {
    transform: "translateX(0) rotate(0deg)",
    zIndex: 3,
    opacity: 1,
    boxShadow: "0 0 0 2px var(--scry-accent)",
  },
  {
    transform: "translateX(-51px) translateY(16px) rotate(-7deg) scale(0.94)",
    zIndex: 2,
    opacity: 0.82,
    boxShadow: "none",
  },
  {
    transform: "translateX(51px) translateY(23px) rotate(7deg) scale(0.88)",
    zIndex: 1,
    opacity: 0.6,
    boxShadow: "none",
  },
] as const;

/**
 * Fanned, art-only poster stack for the bulk multi-select panel. Renders up to
 * three of the selected titles' posters; the top card sits upright with an
 * accent ring + check badge and the two behind fan out with rotation. Purely
 * decorative — the "{n} selected" count beside it is the accessible readout.
 */
export function TitleBulkPosterStack({
  titles,
}: {
  titles: ReadonlyArray<TitleBulkPosterStackItem>;
}) {
  const cards = titles.slice(0, TITLE_BULK_POSTER_STACK_SLOTS.length);
  if (cards.length === 0) {
    return null;
  }

  return (
    <div
      aria-hidden="true"
      className="relative flex h-[276px] w-full items-center justify-center"
    >
      {cards.map((title, index) => {
        const slot = TITLE_BULK_POSTER_STACK_SLOTS[index];
        return (
          <div
            key={title.id}
            className="absolute h-[249px] w-[186px] overflow-hidden rounded-lg bg-[var(--scry-sticker-ink)]"
            style={{
              transform: slot.transform,
              zIndex: slot.zIndex,
              opacity: slot.opacity,
              boxShadow: slot.boxShadow,
            }}
          >
            <TitlePosterSlot
              src={selectPosterVariantUrl(title.posterUrl, "w250")}
              metadataFetchedAt={title.metadataFetchedAt}
              createdAt={title.createdAt}
              emptyLabel=""
              alt={title.name}
              className="h-full w-full object-cover"
              placeholderClassName="flex h-full w-full items-center justify-center bg-[var(--scry-sticker-ink)]"
            />
            {index === 0 ? (
              <span className="absolute right-3 top-3 flex h-[30px] w-[30px] items-center justify-center rounded-full bg-[var(--scry-accent)]">
                <Check
                  className="h-[18px] w-[18px] text-[var(--primary-foreground)]"
                  strokeWidth={3.4}
                />
              </span>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}
