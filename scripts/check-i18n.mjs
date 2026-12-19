// Verifies that the ru and en dictionaries stay in sync: same keys, same
// {placeholders} (each name used once per string), same leading whitespace, and all four Russian plural forms.
import { readFileSync } from "node:fs";

const load = (file) => {
  const messages = {};
  const line = /^  ("(?:[^"\\]|\\.)*"): ("(?:[^"\\]|\\.)*"),?\s*$/;
  for (const row of readFileSync(file, "utf8").split("\n")) {
    const match = row.match(line);
    if (match) messages[JSON.parse(match[1])] = JSON.parse(match[2]);
  }
  return messages;
};

const en = load(new URL("../src/lib/messages.en.ts", import.meta.url));
const ru = load(new URL("../src/lib/messages.ru.ts", import.meta.url));
const placeholders = (text) => (text.match(/\{\w+\}/g) ?? []).sort().join(",");
const problems = [];

for (const [language, messages] of [["en", en], ["ru", ru]]) {
  for (const [key, text] of Object.entries(messages)) {
    const names = text.match(/\{\w+\}/g) ?? [];
    const repeated = [...new Set(names.filter((name, index) => names.indexOf(name) !== index))];
    if (repeated.length > 0) {
      problems.push(`repeated placeholder in ${language}: ${key} (${repeated.join(", ")})`);
    }
  }
}

for (const key of Object.keys(en)) {
  if (!(key in ru)) {
    problems.push(`missing in ru: ${key}`);
    continue;
  }
  if (placeholders(en[key]) !== placeholders(ru[key])) {
    problems.push(`placeholder mismatch: ${key} (${placeholders(en[key])} vs ${placeholders(ru[key])})`);
  }
  if (/^\s/.test(en[key]) !== /^\s/.test(ru[key])) {
    problems.push(`leading whitespace mismatch: ${key}`);
  }
}
for (const key of Object.keys(ru)) {
  if (!(key in en)) problems.push(`extra in ru: ${key}`);
}
for (const key of Object.keys(en)) {
  const match = key.match(/^(count\.\w+)\.one$/);
  if (!match) continue;
  for (const form of ["one", "few", "many", "other"]) {
    if (!(`${match[1]}.${form}` in ru)) problems.push(`missing ru plural form: ${match[1]}.${form}`);
  }
}

if (problems.length > 0) {
  console.error(problems.join("\n"));
  console.error(`i18n check FAILED (${problems.length} problem(s)).`);
  process.exit(1);
}
console.log(`i18n check passed: ${Object.keys(en).length} keys in en and ru.`);
