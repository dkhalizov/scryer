import test from "node:test";
import assert from "node:assert/strict";
import { t, loadLocaleDictionary } from "../i18n/index.ts";
import ru from "../i18n/locales/ru.ts";
import {
  ERROR_REASON_KEYS,
  errorReasonMessage,
  userFacingGraphQlErrorMessage,
} from "./error-message.ts";

// A Russian page never loads English, so the check must work without it.
await loadLocaleDictionary("rus");
const translate = (key: string) => t(key, "rus");

test("a reason text without its value gives way to the server's sentence", () => {
  const vague = Object.values(ERROR_REASON_KEYS).filter((key) =>
    /выбранное значение|запрошенн(ое|ого) значени/i.test(ru[key] ?? ""),
  );
  assert.ok(vague.length > 0);
  for (const key of vague) {
    assert.equal(
      errorReasonMessage(key, "name must not exceed 64 characters", translate),
      "name must not exceed 64 characters",
      key,
    );
    assert.equal(errorReasonMessage(key, null, translate), ru[key]);
  }
});

test("a complete reason text stays translated", () => {
  const error = {
    graphQLErrors: [
      {
        message: "English sentence",
        extensions: {
          code: "VALIDATION_ERROR",
          reason: "INTEGRATION_DOWNLOAD_NOT_GRABBED",
        },
      },
    ],
  };
  assert.equal(
    userFacingGraphQlErrorMessage(error, "Failed", translate),
    ru[ERROR_REASON_KEYS.INTEGRATION_DOWNLOAD_NOT_GRABBED],
  );
});
