import assert from "node:assert/strict";
import test from "node:test";
import {
  createOAuthClientRegistrationMutation,
  deleteMyPasskeyMutation,
  totpDisableMutation,
  totpEnrollmentCompleteMutation,
} from "./mutations.ts";

test("OAuth client creation aliases the schema field to the UI response key", () => {
  assert.match(
    createOAuthClientRegistrationMutation,
    /createOAuthClientRegistration: createOauthClientRegistration\(input: \$input\)/,
  );
});

test("a factor change asks for the session that replaces the one it ends", () => {
  for (const mutation of [
    deleteMyPasskeyMutation,
    totpDisableMutation,
    totpEnrollmentCompleteMutation,
  ]) {
    assert.match(mutation, /login \{\s+token\s+user \{/);
    assert.match(mutation, /persistSession/);
  }
});
