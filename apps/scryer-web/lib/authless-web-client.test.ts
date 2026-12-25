import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import ts from "typescript";

const PROOF_URL = "http://localhost/authless-client";

/** An answer that is already over, so the next call needs a fresh one. */
const answer = (proof: string, url = PROOF_URL) => {
  const response = new Response(JSON.stringify({ proof, expiresAt: 0 }));
  Object.defineProperty(response, "url", { value: url });
  return Promise.resolve(response);
};

function load(early: Promise<Response>) {
  const fetched: string[] = [];
  const code = ts.transpileModule(
    readFileSync(new URL("./authless-web-client.ts", import.meta.url), "utf8"),
    { compilerOptions: { module: ts.ModuleKind.CommonJS } },
  ).outputText;
  const exports = {} as typeof import("./authless-web-client.ts");
  new Function("require", "exports", "window", "fetch", code)(
    () => ({ getRuntimeBackendUrl: () => PROOF_URL }),
    exports,
    { __SCRYER_AUTHLESS_CLIENT__: early },
    (url: string) => {
      fetched.push(url);
      return answer("later");
    },
  );
  return { proof: exports.getAuthlessWebClientProof, fetched };
}

test("the proof index.html asked for is used once, without a second request", async () => {
  const { proof, fetched } = load(answer("early"));
  // Requests that start together share it, as they share a fetched one.
  assert.deepEqual(await Promise.all([proof(), proof()]), ["early", "early"]);
  assert.deepEqual(fetched, []);
  assert.equal(await proof(), "later");
  assert.deepEqual(fetched, [PROOF_URL]);
});

test("a proof from another address is not used", async () => {
  const { proof, fetched } = load(answer("early", "http://localhost/ui/x"));
  assert.equal(await proof(), "later");
  assert.deepEqual(fetched, [PROOF_URL]);
});
