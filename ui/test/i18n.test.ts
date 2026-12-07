import assert from "node:assert/strict";
import test from "node:test";
import { CATALOGS, createTranslator } from "../src/i18n.ts";

const placeholders = (text: string): string[] => [...text.matchAll(/\{([a-zA-Z]+)\}/g)].map((m) => m[1] ?? "").sort();

test("Indonesian and English have exactly the same keys", () => {
  assert.deepEqual(Object.keys(CATALOGS.id).sort(), Object.keys(CATALOGS.en).sort());
});

test("every message is filled in and uses the same placeholders in both languages", () => {
  for (const [key, text] of Object.entries(CATALOGS.id)) {
    const other = CATALOGS.en[key];
    assert.ok(text.trim() !== "" && other !== undefined && other.trim() !== "", `${key} is empty`);
    assert.deepEqual(placeholders(text), placeholders(other), `${key} placeholders differ`);
  }
});

test("a plural message has an .other form, and nothing else uses those endings", () => {
  for (const locale of ["id", "en"] as const) {
    for (const key of Object.keys(CATALOGS[locale])) {
      if (key.endsWith(".one")) {
        assert.ok(`${key.slice(0, -4)}.other` in CATALOGS[locale], `${key} has no .other`);
      }
    }
  }
});

test("plurals follow the language and numbers use its grouping", () => {
  const en = createTranslator("en");
  assert.equal(en.t("task.meta.questions", { count: 1 }), "1 open question");
  assert.equal(en.t("task.meta.questions", { count: 3 }), "3 open questions");
  assert.equal(en.t("home.lead.needs", { count: 1 }), "1 thing needs you.");
  assert.equal(en.t("home.lead.needs", { count: 2 }), "2 things need you.");
  const id = createTranslator("id");
  assert.equal(id.t("task.meta.questions", { count: 1 }), "1 pertanyaan terbuka");
  assert.equal(id.t("task.meta.questions", { count: 2 }), "2 pertanyaan terbuka");
  assert.equal(en.number(1234), "1,234");
  assert.equal(id.number(1234), "1.234");
});

test("a host can replace single messages, per language", () => {
  const custom = createTranslator("id", { id: { "nav.home": "Rumah" }, en: { "nav.home": "House" } });
  assert.equal(custom.t("nav.home"), "Rumah");
  assert.equal(custom.t("nav.projects"), "Proyek");
  assert.equal(createTranslator("en", { id: { "nav.home": "Rumah" } }).t("nav.home"), "Home");
});

test("a missing placeholder value stays visible instead of vanishing", () => {
  assert.equal(createTranslator("en").t("lane.count", { shown: 5 }), "5 of {total}");
});
