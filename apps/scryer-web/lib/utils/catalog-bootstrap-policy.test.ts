import assert from "node:assert/strict";
import test from "node:test";

import {
  catalogRootValidationState,
  configuredCatalogLibraries,
  resolveCatalogSurfacePhase,
} from "./catalog-bootstrap-policy.ts";

test("existing catalog content takes precedence over invalid roots", () => {
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: true,
      hasConfiguredRoots: true,
      loadedTitleCount: 3,
      rootValidationState: "invalid",
    }),
    "content",
  );
});

test("an empty catalog distinguishes invalid, valid, and unavailable roots", () => {
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: true,
      hasConfiguredRoots: true,
      loadedTitleCount: 0,
      rootValidationState: "invalid",
    }),
    "rootsInvalid",
  );
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: true,
      hasConfiguredRoots: true,
      loadedTitleCount: 0,
      rootValidationState: "valid",
    }),
    "empty",
  );
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: true,
      hasConfiguredRoots: true,
      loadedTitleCount: 0,
      rootValidationState: "unavailable",
    }),
    "empty",
  );
});

test("mixed roots remain usable and unavailable validation does not block", () => {
  assert.equal(
    catalogRootValidationState({
      validPaths: ["/data/TV"],
      invalidPaths: ["/data/tv"],
      unavailable: false,
    }),
    "valid",
  );
  assert.equal(
    catalogRootValidationState({
      validPaths: [],
      invalidPaths: ["/data/tv"],
      unavailable: true,
    }),
    "unavailable",
  );
  assert.equal(
    catalogRootValidationState({
      validPaths: [],
      invalidPaths: ["/data/tv"],
      unavailable: false,
    }),
    "invalid",
  );
});

test("a missing configured root replaces only an empty catalog", () => {
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: true,
      hasConfiguredRoots: false,
      loadedTitleCount: null,
      rootValidationState: "notRun",
    }),
    "resolving",
  );
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: true,
      hasConfiguredRoots: false,
      loadedTitleCount: 0,
      rootValidationState: "notRun",
    }),
    "rootsMissing",
  );
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: true,
      hasConfiguredRoots: false,
      loadedTitleCount: 4,
      rootValidationState: "notRun",
    }),
    "content",
  );
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: false,
      hasConfiguredRoots: false,
      loadedTitleCount: 1,
      rootValidationState: "notRun",
    }),
    "content",
  );
});

test("a configured root whose folder is missing reads as invalid, not as absent", () => {
  const configured = configuredCatalogLibraries([
    { roots: [{ path: "/data/anime" }] },
    { roots: [{ path: " " }] },
  ]);
  assert.equal(configured.length, 1);
  assert.equal(
    resolveCatalogSurfacePhase({
      canManageLibrarySettings: true,
      hasConfiguredRoots: configured.length > 0,
      loadedTitleCount: 0,
      rootValidationState: "invalid",
    }),
    "rootsInvalid",
  );
});
