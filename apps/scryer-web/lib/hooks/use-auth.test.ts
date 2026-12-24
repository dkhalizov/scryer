import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import test from "node:test";
import { cacheExchange, Client, fetchExchange } from "@urql/core";
import ts from "typescript";

const require = createRequire(import.meta.url);

const authRuntimeStateQuery =
  "query AuthRuntimeState { authRuntimeState { initialAuthenticationStage effectiveFormLoginEnabled } }";
const meQuery = "query Me { me { id } }";

test("the session is loaded with the runtime state the first-run choice left behind", async () => {
  let stage = "choice";
  const sent: string[] = [];
  const backendClient = new Client({
    url: "http://localhost/graphql",
    preferGetMethod: false,
    requestPolicy: "network-only",
    exchanges: [cacheExchange, fetchExchange],
    fetch: async (_url, init) => {
      const { operationName } = JSON.parse(String(init?.body));
      sent.push(operationName);
      const data =
        operationName === "Me"
          ? { me: { __typename: "User", id: "owner" } }
          : {
              authRuntimeState: {
                __typename: "AuthRuntimeState",
                initialAuthenticationStage: stage,
                effectiveFormLoginEnabled: false,
              },
            };
      return new Response(JSON.stringify({ data }), {
        headers: { "content-type": "application/json" },
      });
    },
  });
  const overrides: Record<string, unknown> = {
    "@/lib/graphql/urql-client": { backendClient },
    "@/lib/graphql/queries": { authRuntimeStateQuery, meQuery },
    "@/lib/graphql/mutations": {},
    "@/lib/utils/jwt": {},
    "@/lib/utils/auth-session-persistence": {},
    "@/lib/utils/permissions": { normalizeJwtPermissionClaims: () => ({}) },
  };
  const code = ts.transpileModule(
    readFileSync(new URL("./use-auth.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS } },
  ).outputText;
  const exports = {} as typeof import("./use-auth.ts");
  new Function("require", "exports", code)(
    (id: string) => overrides[id] ?? require(id),
    exports,
  );

  // The authentication gate asks first, which fills the client's cache.
  await backendClient.query(authRuntimeStateQuery, {}).toPromise();
  await exports.refreshInitialAuthenticationSession(() => {
    stage = "application";
  });

  // Without a login the owner comes from "me", which "choice" never asks for.
  assert.deepEqual(sent, ["AuthRuntimeState", "AuthRuntimeState", "Me"]);
});
