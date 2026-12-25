import test from "node:test";
import assert from "node:assert/strict";
import {
  importConnectionBlocker,
  importConnectionErrorKey,
} from "./import-connection.ts";

test("the import step names the field that is wrong", () => {
  const blocker = (baseUrl: string, apiKey: string) =>
    importConnectionBlocker({ baseUrl, apiKey });
  assert.equal(blocker("not a url", "0123456789"), "setup.importUrlInvalid");
  assert.equal(
    blocker("http://not a url", "0123456789"),
    "setup.importUrlInvalid",
  );
  assert.equal(
    blocker("http://localhost:8989", "abc"),
    "setup.importApiKeyMissing",
  );
  assert.equal(blocker("http://localhost:8989", "0123456789"), null);
});

test("log sentences become plain reasons", () => {
  assert.equal(
    importConnectionErrorKey("call failed: error sending request for url"),
    "setup.nothingAnswers",
  );
  assert.equal(
    importConnectionErrorKey("call returned non-json: expected value"),
    "setup.notTheRightApp",
  );
  assert.equal(importConnectionErrorKey("invalid API key"), null);
});
