import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

import { buildSchema, type GraphQLEnumType } from "graphql";

import { DOMAIN_EVENT_TYPES } from "./domain-event-types.ts";

test("the audit filter offers exactly the event types of the API", () => {
  const schema = buildSchema(
    readFileSync(
      new URL("../../../../api/graphql/schema.graphql", import.meta.url),
      "utf8",
    ),
  );
  const type = schema.getType("DomainEventTypeValue") as GraphQLEnumType;
  assert.deepEqual(
    [...DOMAIN_EVENT_TYPES],
    type
      .getValues()
      .map((value) => value.name)
      .sort(),
  );
});
