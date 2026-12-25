import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import ts from "typescript";

test("the proof index.html asked for is used once, without a second request", async () => {
  const answer = (proof: string, expiresAt: number) =>
    Promise.resolve(new Response(JSON.stringify({ proof, expiresAt })));
  // Already over, so the second call needs a fresh one.
  const window = { __SCRYER_AUTHLESS_CLIENT__: answer("early", 0) };
  const fetched: string[] = [];
  const code = ts.transpileModule(
    readFileSync(new URL("./authless-web-client.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS } },
  ).outputText;
  const exports = {} as typeof import("./authless-web-client.ts");
  new Function("require", "exports", "window", "fetch", code)(
    () => ({ getRuntimeBackendUrl: (path: string) => path }),
    exports,
    window,
    (url: string) => {
      fetched.push(url);
      return answer("later", 0);
    },
  );

  // Requests that start together share it, as they share a fetched one.
  assert.deepEqual(
    await Promise.all([
      exports.getAuthlessWebClientProof(),
      exports.getAuthlessWebClientProof(),
    ]),
    ["early", "early"],
  );
  assert.deepEqual(fetched, []);
  assert.equal(await exports.getAuthlessWebClientProof(), "later");
  assert.deepEqual(fetched, ["/authless-client"]);
});
