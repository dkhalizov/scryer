import assert from "node:assert/strict";
import test from "node:test";
import * as titleSelection from "./title-selection.ts";

function titles(...ids: string[]): { id: string }[] {
  return ids.map((id) => ({ id }));
}

test("selection order does not affect the key", () => {
  assert.equal(
    titleSelection.selectedTitleIdsKey(titles("title-c", "title-a", "title-b")),
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-b", "title-c")),
  );
});

test("an added title changes the key", () => {
  assert.notEqual(
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-b")),
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-b", "title-c")),
  );
});

test("a removed title changes the key", () => {
  assert.notEqual(
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-b", "title-c")),
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-c")),
  );
});

test("a swapped title changes the key", () => {
  assert.notEqual(
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-b")),
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-z")),
  );
});

test("an empty selection keys to the empty string", () => {
  assert.equal(titleSelection.selectedTitleIdsKey([]), "");
});

test("a single selection is not confused with a longer one sharing its prefix", () => {
  assert.notEqual(
    titleSelection.selectedTitleIdsKey(titles("title-a")),
    titleSelection.selectedTitleIdsKey(titles("title-ab")),
  );
});

test("duplicate ids collapse so the key describes the id set", () => {
  assert.equal(
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-a", "title-b")),
    titleSelection.selectedTitleIdsKey(titles("title-a", "title-b")),
  );
});
