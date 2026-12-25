import test from "node:test";
import assert from "node:assert/strict";

import {
  requestLeaseBadge,
  requestRuleReadsRequester,
} from "./request-rule-sets.ts";

test("a matcher reading requester fields raises the permission hint", () => {
  assert.equal(
    requestRuleReadsRequester(
      'deny if {\n  input.requester.username == "sample-member"\n}',
    ),
    true,
  );
  assert.equal(
    requestRuleReadsRequester(
      'approve if {\n  "auto_approve" in input["requester"].library_permissions\n}',
    ),
    true,
  );
});

test("requester mentioned only in a comment or another field does not", () => {
  assert.equal(
    requestRuleReadsRequester(
      '# input.requester is not read here\napprove if {\n  input.request.origin == "web"\n}',
    ),
    false,
  );
  assert.equal(
    requestRuleReadsRequester(
      'manual if {\n  input.request.origin == "api"\n}',
    ),
    false,
  );
});

test("the lease badge claims only what the request or its live hold says", () => {
  const lease = {
    requestedDays: 30,
    approvedDays: 30,
    state: "DORMANT" as const,
    startsAt: null,
    expiresAt: null,
  };
  const approved = { status: "APPROVED", approvedLeaseDays: 30 };
  assert.deepEqual(requestLeaseBadge({ status: "PENDING" }), {
    variant: "requestedForever",
  });
  assert.deepEqual(
    requestLeaseBadge({ status: "REJECTED", requestedLeaseDays: 30 }),
    { variant: "requested", days: 30 },
  );
  assert.deepEqual(
    requestLeaseBadge({ status: "APPROVED", approvedLeaseDays: null }),
    { variant: "forever" },
  );
  assert.equal(requestLeaseBadge(approved), null);
  assert.deepEqual(requestLeaseBadge({ ...approved, lease }), {
    variant: "dormant",
    days: 30,
  });
  assert.deepEqual(
    requestLeaseBadge({
      ...approved,
      lease: { ...lease, expiresAt: "2027-06-01T20:00:00Z" },
    }),
    { variant: "active", expiresAt: "2027-06-01T20:00:00Z" },
  );
});
