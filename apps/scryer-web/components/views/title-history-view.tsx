import { LibraryMultiSelect } from "@/components/common/library-multi-select";
import { TitleAutocompletePicker } from "@/components/common/title-autocomplete-picker";
import { ActivitySquare, ChevronRight } from "lucide-react";
import { Button } from "@/components/ui/button";
import { UnderlineFilterButton } from "@/components/common/underline-filter-button";
import {
  HISTORY_TABLE_SHELL_CLASS,
  HistoryEventTable,
} from "@/components/common/history-event-table";
import type {
  LibraryRecord,
  TitleHistoryEvent,
  TitleRecord,
} from "@/lib/types";
import { useTranslate } from "@/lib/context/translate-context";
import { cn } from "@/lib/utils";
import { HistoryEventTypeMultiSelect } from "@/components/common/history-event-type-multi-select";
import { HistoryEventIcon } from "@/components/common/history-event-icon";
import { getTitleHistoryFilterLabel } from "@/components/common/title-history-event-meta";
import { LoadingMark } from "@/components/common/loading-mark";

export function TitleHistoryView({
  events,
  totalCount,
  loading,
  error,
  activeFilters,
  availableFilters,
  selectedTitle,
  libraries,
  librariesLoading,
  selectedLibraryIds,
  currentPage,
  pageSize,
  onSelectedTitleChange,
  onSelectedLibraryIdsChange,
  onActiveFiltersChange,
  onPreviousPage,
  onNextPage,
  onRetry,
  hasPreviousPage,
  hasNextPage,
}: {
  events: TitleHistoryEvent[];
  totalCount: number;
  loading: boolean;
  error: string | null;
  activeFilters: string[];
  availableFilters: string[];
  selectedTitle: TitleRecord | null;
  libraries: LibraryRecord[];
  librariesLoading: boolean;
  selectedLibraryIds: string[];
  currentPage: number;
  pageSize: number;
  onSelectedTitleChange: (title: TitleRecord | null) => void;
  onSelectedLibraryIdsChange: (libraryIds: string[]) => void;
  onActiveFiltersChange: (eventTypes: string[]) => void;
  onPreviousPage: () => void;
  onNextPage: () => void;
  onRetry?: (importId: string, password?: string) => Promise<void>;
  hasPreviousPage: boolean;
  hasNextPage: boolean;
}) {
  const t = useTranslate();
  const pageStart = totalCount === 0 ? 0 : currentPage * pageSize + 1;
  const pageEnd = totalCount === 0 ? 0 : currentPage * pageSize + events.length;
  // The tab row toggles one type at a time; selecting every type is the same
  // as no filter, matching the multi-select used at narrower widths.
  const toggleFilter = (eventType: string) => {
    const next = activeFilters.includes(eventType)
      ? activeFilters.filter((selected) => selected !== eventType)
      : [...activeFilters, eventType];
    onActiveFiltersChange(next.length === availableFilters.length ? [] : next);
  };

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col px-4 py-5 sm:px-6 md:px-[30px] md:py-[26px]">
      <div className="mb-4 flex items-center gap-1.5 max-xl:hidden text-[12.5px] text-[var(--scry-faint)]">
        <span>{t("nav.group.automation")}</span>
        <ChevronRight className="h-3.5 w-3.5" />
        <span className="font-semibold text-[var(--scry-accent-text)]">
          {t("activity.history")}
        </span>
      </div>
      <div className="mb-6 flex min-w-0 items-center gap-4">
        <div className="flex shrink-0 items-center text-[var(--scry-muted)]">
          <ActivitySquare className="h-[23px] w-[23px]" />
        </div>
        <h1 className="text-[25px] font-bold tracking-normal text-[var(--scry-ink2)]">
          {t("activity.history")}
        </h1>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-3">
        <div className="flex flex-col gap-3 rounded-lg border border-[var(--scry-border3)] bg-[var(--scry-surfC)] p-3">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
            <TitleAutocompletePicker
              ariaLabel={t("title.filterPlaceholder")}
              className="w-full sm:max-w-sm"
              placeholder={t("title.filterPlaceholder")}
              selectedTitle={selectedTitle}
              selectedTitleId={selectedTitle?.id ?? null}
              onSelectedTitleChange={onSelectedTitleChange}
            />
            <LibraryMultiSelect
              libraries={libraries}
              selectedLibraryIds={selectedLibraryIds}
              onSelectedLibraryIdsChange={onSelectedLibraryIdsChange}
              disabled={librariesLoading}
              triggerClassName="h-10 w-full rounded-lg text-[13px] sm:w-[200px]"
            />
            <div className="w-full sm:w-auto lg:hidden">
              <HistoryEventTypeMultiSelect
                id="history-event-types"
                eventTypes={availableFilters}
                selectedEventTypes={activeFilters}
                onSelectedEventTypesChange={onActiveFiltersChange}
                triggerClassName="h-10 w-full rounded-lg text-[13px] sm:w-[320px]"
              />
            </div>
          </div>
          <div className="relative top-px hidden min-h-10 min-w-0 max-w-full flex-wrap items-center justify-start gap-x-5 gap-y-1 border-0 bg-transparent p-0 shadow-none lg:flex">
            <UnderlineFilterButton
              selected={activeFilters.length === 0}
              onClick={() => onActiveFiltersChange([])}
              label={t("history.allEvents")}
            />
            {availableFilters.map((eventType) => (
              <UnderlineFilterButton
                key={eventType}
                selected={activeFilters.includes(eventType)}
                onClick={() => toggleFilter(eventType)}
                icon={<HistoryEventIcon eventType={eventType} size={14} />}
                label={getTitleHistoryFilterLabel(eventType, t)}
              />
            ))}
          </div>
        </div>
        {loading && events.length === 0 ? (
          <div className="flex items-center gap-2 py-8 text-sm text-[var(--scry-muted3)]">
            <LoadingMark className="h-4 w-4" />
            <span>{t("label.loading")}</span>
          </div>
        ) : error ? (
          <p className="py-8 text-sm text-[var(--scry-danger-text)]">{error}</p>
        ) : (
          <div
            className={cn(
              HISTORY_TABLE_SHELL_CLASS,
              "min-h-0 flex-1 overflow-auto",
            )}
          >
            <HistoryEventTable
              events={events}
              showTitle
              showActor
              onRetry={onRetry}
              emptyMessage={t("history.empty")}
            />
          </div>
        )}
        <div className="flex shrink-0 flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
          <p className="text-[12.5px] text-[var(--scry-muted3)]">
            {t("pendingImports.pageRange", {
              start: pageStart,
              end: pageEnd,
              total: totalCount,
            })}
          </p>
          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant="secondary"
              size="sm"
              className="h-9 rounded-lg border-[var(--scry-border2)] bg-[var(--scry-inset)] px-3 text-[13px] text-[var(--scry-body)] shadow-none hover:bg-[var(--scry-hover)]"
              disabled={!hasPreviousPage || loading}
              onClick={onPreviousPage}
            >
              {t("pendingImports.prev")}
            </Button>
            <Button
              type="button"
              variant="secondary"
              size="sm"
              className="h-9 rounded-lg border-[var(--scry-border2)] bg-[var(--scry-inset)] px-3 text-[13px] text-[var(--scry-body)] shadow-none hover:bg-[var(--scry-hover)]"
              disabled={!hasNextPage || loading}
              onClick={onNextPage}
            >
              {t("pendingImports.next")}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
