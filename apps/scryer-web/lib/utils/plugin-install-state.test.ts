import assert from "node:assert/strict";
import test from "node:test";

import {
  applySuccessfulPluginOperationState,
  claimPluginTerminalOperation,
  hasPluginFileHeader,
} from "./plugin-install-state.ts";

test("successful upgrades advance installed state", () => {
  const result = applySuccessfulPluginOperationState(
    {
      installInProgress: true,
      isInstalled: true,
      updateAvailable: true,
      installedVersion: "1.0.0",
      latestVersion: "1.1.0",
      version: "1.1.0",
    },
    "UPGRADE",
  );

  assert.equal(result.installInProgress, false);
  assert.equal(result.updateAvailable, false);
  assert.equal(result.installedVersion, "1.1.0");
});

test("terminal operations can be claimed only once", () => {
  const claimed = new Set<string>();

  assert.equal(claimPluginTerminalOperation(claimed, "plugin-1"), true);
  assert.equal(claimPluginTerminalOperation(claimed, "plugin-1"), false);
});

test("only a WebAssembly or zstd header passes as a plugin file", () => {
  assert.ok(hasPluginFileHeader(new Uint8Array([0x00, 0x61, 0x73, 0x6d])));
  assert.ok(hasPluginFileHeader(new Uint8Array([0x28, 0xb5, 0x2f, 0xfd])));
  assert.ok(!hasPluginFileHeader(new TextEncoder().encode("demo")));
  assert.ok(!hasPluginFileHeader(new Uint8Array([0x00])));
});
