import * as React from "react";
import { Check } from "lucide-react";
import { cn } from "@/lib/utils";

import { TitlePosterSlot } from "@/components/title-poster-slot";
import { selectPosterVariantUrl } from "@/lib/utils/poster-images";
import { LoadingMark } from "@/components/common/loading-mark";

/**
 * P93: the title page's top. The backdrop is a band at full strength that
 * fades into the page; the poster overlaps it and the title sits below it.
 * The page's "← Library" link is the way back, so there is no close button.
 */
export function TitleWorkspaceHero({
  backgroundUrl,
  headerActions,
  children,
}: {
  backgroundUrl?: string | null;
  /** Kept for callers; the title page no longer closes in place. */
  closeLabel?: string;
  onClose?: () => void;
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
    <section
      data-backdrop={displayedBackgroundUrl ? "" : undefined}
      className="title-hero relative mb-6"
    >
      {displayedBackgroundUrl ? (
        <div className="title-hero-band" aria-hidden="true">
          <img
            src={displayedBackgroundUrl}
            alt=""
            loading="lazy"
            decoding="async"
            onError={() => setFailedBackgroundUrl(displayedBackgroundUrl)}
          />
        </div>
      ) : null}
      {headerActions ? (
        <div className="absolute right-4 top-4 z-10 flex items-center gap-1.5">
          {headerActions}
        </div>
      ) : null}
      <div className="title-hero-row relative flex flex-col gap-6 px-[18px] sm:flex-row sm:px-6">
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
        "title-hero-poster relative mx-auto h-[300px] w-[200px] shrink-0 overflow-hidden rounded-[12px] bg-[var(--scry-inset)] sm:mx-0",
        belowLeadingAction && "sm:mt-0",
      )}
    >
      {children}
    </div>
  );
}

export function TitleWorkspaceActionGrid({
  id,
  children,
}: {
  id?: string;
  /** Kept for callers; the actions now wrap as one row. */
  columns?: 6 | 7;
  children: React.ReactNode;
}) {
  return (
    <div id={id} className="mb-6 flex flex-wrap items-center gap-2">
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
        "inline-flex h-10 min-w-0 items-center gap-2 rounded-[10px] border border-[var(--scry-border2)] bg-card px-3.5 text-[var(--scry-ink2)] transition hover:bg-[var(--scry-hover)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--scry-focus)] disabled:cursor-not-allowed disabled:opacity-55",
        active && "border-transparent bg-[var(--scry-nav-active-bg)] text-[var(--scry-ink)]",
        // Delete stands apart at the end of the row, never one among equals.
        destructive &&
          "order-last border-transparent bg-transparent text-destructive hover:bg-[var(--scry-danger-bg)] hover:text-destructive sm:ml-auto",
      )}
      disabled={actionDisabled}
      onClick={onClick}
    >
      {loading ? (
        <LoadingMark className="size-4" />
      ) : (
        <Icon className="size-4" />
      )}
      <span className="truncate text-[14px] font-semibold">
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
        "border-t border-[var(--scry-border)] pb-2 pt-5",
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
        <Icon className="h-4 w-4 shrink-0 text-[var(--scry-muted3)]" />
        <h3 className="truncate text-[20px] font-bold text-[var(--scry-ink2)]">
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
