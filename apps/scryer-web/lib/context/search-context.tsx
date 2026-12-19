import { createContext, useContext } from "react";
import type {
  GlobalSearchCatalogActions,
  UseGlobalSearchResult,
} from "@/lib/hooks/use-global-search";

export const SearchContext = createContext<UseGlobalSearchResult | null>(null);
export const SearchCatalogContext =
  createContext<GlobalSearchCatalogActions | null>(null);

export function useSearchContext(): UseGlobalSearchResult {
  const ctx = useContext(SearchContext);
  if (!ctx)
    throw new Error("useSearchContext must be used within SearchProvider");
  return ctx;
}

/** The add/request part of the search state; unchanged while the user types. */
export function useSearchCatalog(): GlobalSearchCatalogActions {
  const ctx = useContext(SearchCatalogContext);
  if (!ctx)
    throw new Error("useSearchCatalog must be used within SearchProvider");
  return ctx;
}
