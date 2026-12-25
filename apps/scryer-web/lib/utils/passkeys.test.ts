import test from "node:test";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import type { Client } from "@urql/core";

registerHooks({
  resolve(specifier, context, nextResolve) {
    // The real client reads the page's configuration; the test passes its own.
    if (specifier === "@/lib/graphql/urql-client") {
      return nextResolve(
        "data:text/javascript,export const backendClient = null;",
        context,
      );
    }
    if (specifier.startsWith("@/lib/")) {
      const path = specifier.slice("@/lib/".length);
      return nextResolve(
        new URL(`../${path}.ts`, import.meta.url).href,
        context,
      );
    }
    return nextResolve(specifier, context);
  },
});

test("a refused passkey request keeps the server's error code", async () => {
  Object.assign(globalThis, {
    window: {},
    PublicKeyCredential: class {},
  });
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: { credentials: { create: () => null, get: () => null } },
  });
  const { registerPasskey } = await import("./passkeys.ts");
  const refused = Object.assign(new Error("sign in again"), {
    graphQLErrors: [{ extensions: { code: "REAUTHENTICATION_REQUIRED" } }],
  });
  const client = {
    mutation: () => ({ toPromise: async () => ({ error: refused }) }),
  } as unknown as Client;

  await assert.rejects(registerPasskey(client), (error) => error === refused);
});
