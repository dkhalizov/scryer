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

type Answer = { data?: unknown; fails?: boolean };

/** use-auth.ts on a client whose server is `answer`. */
function loadUseAuth(
  answer: (operationName: string) => Answer | Promise<Answer>,
) {
  const sent: string[] = [];
  const backendClient = new Client({
    url: "http://localhost/graphql",
    preferGetMethod: false,
    requestPolicy: "network-only",
    exchanges: [cacheExchange, fetchExchange],
    fetch: async (_url, init) => {
      const { operationName } = JSON.parse(String(init?.body));
      sent.push(operationName);
      const { data, fails } = await answer(operationName);
      return fails
        ? new Response("", { status: 502 })
        : new Response(JSON.stringify({ data }), {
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
  // A browser that keeps no session.
  const storage = { getItem: () => null };
  new Function("require", "exports", "sessionStorage", "localStorage", code)(
    (id: string) => overrides[id] ?? require(id),
    exports,
    storage,
    storage,
  );
  return { auth: exports, backendClient, sent };
}

const runtimeState = (stage: string) => ({
  authRuntimeState: {
    __typename: "AuthRuntimeState",
    initialAuthenticationStage: stage,
    effectiveFormLoginEnabled: false,
  },
});
const owner = { me: { __typename: "User", id: "owner" } };

test("the session is loaded with the runtime state the first-run choice left behind", async () => {
  let stage = "choice";
  const { auth, backendClient, sent } = loadUseAuth((operationName) => ({
    data: operationName === "Me" ? owner : runtimeState(stage),
  }));

  // The authentication gate asks first, which fills the client's cache.
  await backendClient.query(authRuntimeStateQuery, {}).toPromise();
  sent.length = 0;
  await auth.refreshInitialAuthenticationSession(() => {
    stage = "application";
  });

  // Both are asked again, and side by side: without a token only "me" can
  // name the owner.
  assert.deepEqual(sent.sort(), ["AuthRuntimeState", "Me"]);
  const snapshot = await auth.loadAuthBootstrapSnapshot();
  assert.equal(snapshot.effectiveFormLoginEnabled, false);
  assert.equal(snapshot.user?.id, "owner");
});

// A read in the wrong order waits for ever, so these two have a time limit.
const HANGS = { timeout: 5_000 };

test(
  "the user is asked for before the runtime state has answered",
  HANGS,
  async () => {
    let meAsked = () => {};
    const asked = new Promise<void>((resolve) => (meAsked = resolve));
    const { auth, sent } = loadUseAuth(async (operationName) => {
      if (operationName === "Me") {
        meAsked();
        return { data: owner };
      }
      await asked;
      return { data: runtimeState("application") };
    });

    assert.equal((await auth.loadAuthBootstrapSnapshot()).user?.id, "owner");
    assert.equal(sent.length, 2);
  },
);

test("a session read ahead of a server that is not there yet is read again", async () => {
  let up = false;
  const { auth, backendClient } = loadUseAuth((operationName) =>
    up
      ? { data: operationName === "Me" ? owner : runtimeState("application") }
      : { fails: true },
  );

  const early = auth.loadAuthBootstrapSnapshot();
  assert.equal((await early).effectiveFormLoginEnabled, null);

  // The gate's retry, then the shell it lets in.
  up = true;
  await backendClient.query(authRuntimeStateQuery, {}).toPromise();
  const snapshot = await auth.loadAuthBootstrapSnapshot();
  assert.equal(snapshot.effectiveFormLoginEnabled, false);
  assert.equal(snapshot.user?.id, "owner");
});

test(
  "the shell does not join a read whose runtime state has already failed",
  HANGS,
  async () => {
    let up = false;
    let answerMe = () => {};
    const meIsHeld = new Promise<void>((resolve) => (answerMe = resolve));
    const { auth, backendClient } = loadUseAuth((operationName) =>
      up
        ? { data: operationName === "Me" ? owner : runtimeState("application") }
        : { fails: true },
    );
    const query = backendClient.query.bind(backendClient);
    let holds = 1;
    backendClient.query = ((document: string, ...rest: [never, never]) => {
      const source = query(document, ...rest);
      if (document !== meQuery || holds-- <= 0) return source;
      return { toPromise: () => meIsHeld.then(() => ({ error: new Error() })) };
    }) as typeof backendClient.query;

    const early = auth.loadAuthBootstrapSnapshot();
    await query(authRuntimeStateQuery, {}).toPromise();
    up = true;
    await query(authRuntimeStateQuery, {}).toPromise();

    assert.equal((await auth.loadAuthBootstrapSnapshot()).user?.id, "owner");
    // The dead read ends last and changes nothing.
    answerMe();
    assert.equal((await early).effectiveFormLoginEnabled, null);
    assert.equal((await auth.loadAuthBootstrapSnapshot()).user?.id, "owner");
  },
);
