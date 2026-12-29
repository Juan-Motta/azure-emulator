import test from "node:test";
import assert from "node:assert/strict";
import { chooseLanguage, translator } from "../i18n.js";

test("saved language wins over browser preferences, with an English fallback", () => {
  assert.equal(chooseLanguage("en", "es-CO"), "en");
  assert.equal(chooseLanguage("es", "en-US"), "es");
  assert.equal(chooseLanguage("other", "es-MX"), "es");
  assert.equal(chooseLanguage(null, "fr"), "en");
});

test("only explicit labels are translated, with a literal fallback", () => {
  const messages = {Save:"Guardar"};
  assert.equal(translator(messages, "es")("Save"), "Guardar");
  assert.equal(translator(messages, "en")("Save"), "Save");
  assert.equal(translator(messages, "es")("constructor"), "constructor");
});
