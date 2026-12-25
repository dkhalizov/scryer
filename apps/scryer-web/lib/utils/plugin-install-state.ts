export type PluginInstallOperationKind = "INSTALL" | "UPGRADE";

type PluginInstallState = {
  installInProgress: boolean;
  isInstalled: boolean;
  updateAvailable: boolean;
  installedVersion?: string | null;
  latestVersion?: string | null;
  version: string;
};

export function applySuccessfulPluginOperationState<
  T extends PluginInstallState,
>(plugin: T, operationKind: PluginInstallOperationKind): T {
  return {
    ...plugin,
    installInProgress: false,
    isInstalled: true,
    updateAvailable:
      operationKind === "UPGRADE" ? false : plugin.updateAvailable,
    installedVersion:
      operationKind === "UPGRADE"
        ? (plugin.latestVersion ?? plugin.version)
        : plugin.installedVersion,
  };
}

export function claimPluginTerminalOperation(
  claimedPluginIds: Set<string>,
  pluginId: string,
): boolean {
  if (claimedPluginIds.has(pluginId)) {
    return false;
  }
  claimedPluginIds.add(pluginId);
  return true;
}

const PLUGIN_FILE_HEADERS = [
  [0x00, 0x61, 0x73, 0x6d], // WebAssembly
  [0x28, 0xb5, 0x2f, 0xfd], // zstd, for .wasm.zst
];

/** Whether a file's first bytes can be a plugin; the server checks the rest. */
export function hasPluginFileHeader(bytes: Uint8Array): boolean {
  return PLUGIN_FILE_HEADERS.some((header) =>
    header.every((byte, index) => bytes[index] === byte),
  );
}
