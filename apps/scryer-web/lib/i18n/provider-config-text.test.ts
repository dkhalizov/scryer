import assert from "node:assert/strict";
import test from "node:test";
import {
  subtitleProviderStatusText,
  translateProviderConfigText,
} from "./provider-config-text.ts";
import ru from "./locales/ru.ts";
const t = (key: string) => ru[key] ?? key;
test("known provider schema labels use the selected UI dictionary", () => {
  assert.equal(
    translateProviderConfigText("Known provider", t),
    "Известный провайдер",
  );
  assert.equal(translateProviderConfigText("Base URL", t), "Базовый URL");
});

test("saved subtitle provider statuses are translated, unknown ones stay", () => {
  assert.equal(
    subtitleProviderStatusText("Last search: 3 result(s)", (key, values) =>
      t(key).replace("{{count}}", String(values?.count)),
    ),
    "Последний поиск, результатов: 3",
  );
  assert.equal(
    subtitleProviderStatusText("Connection test: valid", t),
    ru["settings.subtitleProviderTestPassed"],
  );
  assert.equal(
    subtitleProviderStatusText("Something else", t),
    "Something else",
  );
});
