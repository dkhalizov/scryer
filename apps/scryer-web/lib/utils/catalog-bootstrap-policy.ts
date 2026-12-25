export type CatalogSurfacePhase =
  "resolving" | "content" | "empty" | "rootsMissing" | "rootsInvalid" | "error";

export type CatalogRootValidationState =
  "notRun" | "valid" | "invalid" | "unavailable";

type CatalogSurfacePhaseInput = {
  canManageLibrarySettings: boolean;
  hasConfiguredRoots: boolean;
  loadedTitleCount: number | null;
  rootValidationState: CatalogRootValidationState;
};

type CatalogLibraryRootState = {
  roots: readonly { path: string }[];
};

export function configuredCatalogLibraries<T extends CatalogLibraryRootState>(
  libraries: readonly T[],
): T[] {
  return libraries.filter((library) =>
    library.roots.some((root) => root.path.trim().length > 0),
  );
}

export function catalogRootValidationState(result: {
  validPaths: readonly string[];
  invalidPaths: readonly string[];
  unavailable: boolean;
}): CatalogRootValidationState {
  if (result.validPaths.length > 0) {
    return "valid";
  }
  if (result.unavailable) {
    return "unavailable";
  }
  return result.invalidPaths.length > 0 ? "invalid" : "valid";
}

export function resolveCatalogSurfacePhase({
  canManageLibrarySettings,
  hasConfiguredRoots,
  loadedTitleCount,
  rootValidationState,
}: CatalogSurfacePhaseInput): CatalogSurfacePhase {
  // Titles already in the catalog are shown whatever the roots look like; the
  // root prompts only replace an empty catalog.
  if (loadedTitleCount === null) {
    return "resolving";
  }
  if (loadedTitleCount > 0) {
    return "content";
  }
  if (canManageLibrarySettings && !hasConfiguredRoots) {
    return "rootsMissing";
  }
  return rootValidationState === "invalid" ? "rootsInvalid" : "empty";
}
