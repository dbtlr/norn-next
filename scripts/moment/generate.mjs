// Writes crates/norn-config/src/schema/moment/data.rs from the pinned
// Moment.js package.
//
//   npm ci --prefix scripts/moment && node scripts/moment/generate.mjs
//
// Ordinals and the digit and comma map are rebuilt from their tables here and
// compared with Moment, so a locale those tables cannot express stops the
// script. The known answers prove the other tables. No build, test or CI step
// runs it.

import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const moment = require("moment/min/moment-with-locales.js");
const { version } = require("moment/package.json");
const licence = readFileSync(require.resolve("moment/LICENSE"), "utf8");
const output = new URL(
  "../../crates/norn-config/src/schema/moment/data.rs",
  import.meta.url,
);

function fail(message) {
  throw new Error(message);
}

// ---- Word forms -----------------------------------------------------------

// Moment picks a month's or a weekday's "format" or "standalone" word by a
// pattern over the expanded format. Each source pattern maps to the Rust rule
// of the same meaning; a pattern not listed here stops the script.
const MONTHS_IN_FORMAT = "MonthsInFormat";
const IS_FORMAT = new Map([
  [String.raw`/D[oD]?(\s)+MMMM/`, "DayThenMonth"],
  [String.raw`/DD?[o.]?(\[[^\[\]]*\]|\s)+MMMM/`, "Czech"],
  [String.raw`/MMMM(\s)+D[oD]?/`, "MonthThenDay"],
  [String.raw`/D[oD]?(\[[^\[\]]*\]|\s)+MMMM?|MMMM?(\[[^\[\]]*\]|\s)+D[oD]?/`, "Lithuanian"],
  [String.raw`/dddd HH:mm/`, "LithuanianWeekday"],
  [String.raw`/D[oD]?(\[[^\[\]]*\]|\s|,)+MMMM?/`, "Pashto"],
  [String.raw`/\[ ?[Ууў] ?(?:мінулую|наступную)? ?\] ?dddd/`, "Belarusian"],
  [String.raw`/\[ ?[Вв] ?(?:прошлую|следующую|эту)? ?] ?dddd/`, "Russian"],
  ["/(წინა|შემდეგ)/", "Georgian"],
]);

// The word functions a locale writes instead of a table, by the source text
// that decides the form. `forms` names, for each form, a format that makes the
// function answer it.
const FUNCTIONS = [
  {
    rule: "Greek",
    source: "/D/.test(format.substring(0, format.indexOf('MMMM')))",
    forms: ["MMMM", "D MMMM"],
  },
  { rule: "Polish", source: String.raw`/D\.? MMMM/.test(format)`, forms: ["MMMM", "D MMMM"] },
  { rule: "Hyphenated", source: "/-MMM-/.test(format)", forms: ["MMM", "-MMM-"] },
  {
    rule: "Ukrainian",
    source: String.raw`/(\[[ВвУу]\]) ?dddd/.test(format)`,
    forms: ["dddd", "[в] dddd", "[] dddd"],
  },
];

/** A month or weekday name table: the rule and the words of each form. */
function names(locale, data, method, count) {
  const at = (index) =>
    method.startsWith("month")
      ? moment.utc(Date.UTC(2026, index, 15))
      : moment.utc(Date.UTC(2026, 0, 4 + index)); // 2026-01-04 is a Sunday.
  const table = data[`_${method}`];
  const words = (format) =>
    Array.from({ length: count }, (_, index) => data[method](at(index), format));
  if (Object.hasOwn(data, method)) {
    const source = data[method].toString().replace(/\s+/g, " ");
    const found = FUNCTIONS.find((f) => source.includes(f.source));
    if (!found) fail(`${locale}: unknown ${method} function: ${source}`);
    return { rule: found.rule, forms: found.forms.map(words) };
  }
  if (Array.isArray(table)) {
    if (table.length !== count) fail(`${locale}: ${method} has ${table.length}`);
    return { rule: "One", forms: [table] };
  }
  const keys = Object.keys(table).sort().join();
  if (keys !== "format,standalone" && keys !== "format,isFormat,standalone") {
    fail(`${locale}: ${method} holds ${keys}`);
  }
  let rule = MONTHS_IN_FORMAT;
  if (table.isFormat) {
    // Only the long names and the long weekdays read their own pattern.
    if (method === "monthsShort") fail(`${locale}: ${method} has a pattern`);
    rule = IS_FORMAT.get(table.isFormat.toString());
    if (!rule) fail(`${locale}: unknown pattern ${table.isFormat}`);
  } else if (method === "weekdays") {
    fail(`${locale}: weekday forms with no pattern`);
  }
  return { rule, forms: [table.standalone, table.format] };
}

// ---- Ordinals -------------------------------------------------------------

// The ordinal kinds in the order `OrdinalKind` lists them, each with the token
// Moment passes to `ordinal` and the numbers that token can reach.
const ORDINALS = [
  ["M", 1, 12],
  ["Q", 1, 4],
  ["D", 1, 31],
  ["DDD", 1, 366],
  ["d", 0, 6],
  ["w", 1, 53],
  ["W", 1, 53],
  ["y", 1, 10000],
];

function affix(data, number, token) {
  const written = String(data.ordinal(number, token));
  const digits = String(number);
  const at = written.indexOf(digits);
  return at < 0
    ? [written, "", false]
    : [written.slice(0, at), written.slice(at + digits.length), true];
}

/** The ordinal of every number in `[first, last]` as runs and a cycle. */
function ordinal(locale, data, [token, first, last]) {
  const all = [];
  for (let n = first; n <= last; n++) all[n] = affix(data, n, token);
  const key = (n) => JSON.stringify(all[n]);
  const runsBelow = (end) => {
    const runs = [];
    for (let n = first; n < end; n++) {
      if (n === first || key(n) !== key(n - 1)) runs.push([n, all[n]]);
    }
    return runs;
  };
  let best = { period: 0, end: last + 1, runs: runsBelow(last + 1) };
  for (const period of [1, 10, 100, 1000]) {
    if (period * 2 > last - first) continue;
    let base = last - period + 1;
    while (base > first && key(base - 1) === key(base - 1 + period)) base--;
    const end = base + period;
    if (end > last) continue;
    const runs = runsBelow(end);
    if (runs.length < best.runs.length) best = { period, end, runs };
  }
  for (let n = first; n <= last; n++) {
    const m = n < best.end ? n : best.end - best.period + ((n - best.end) % best.period);
    const run = best.runs.findLast(([start]) => start <= m);
    const [before, after, numbered] = run[1];
    const rebuilt = numbered ? `${before}${n}${after}` : before;
    if (rebuilt !== String(data.ordinal(n, token))) {
      fail(`${locale}: ordinal ${token} of ${n} does not rebuild`);
    }
  }
  return best;
}

// ---- Meridiem, digits, formats, eras --------------------------------------

/** The meridiem words as runs over the minutes of a day. */
function meridiem(data) {
  const runs = [];
  let previous;
  for (let minutes = 0; minutes < 24 * 60; minutes++) {
    const hour = Math.floor(minutes / 60);
    const upper = data.meridiem(hour, minutes % 60, false);
    const lower = data.meridiem(hour, minutes % 60, true);
    const key = JSON.stringify([upper, lower]);
    if (key !== previous) runs.push([minutes, upper, lower]);
    previous = key;
  }
  return runs;
}

/** What `postformat` writes for each digit and the comma. */
function postformat(locale, data) {
  const map = [..."0123456789,"].map((c) => data.postformat(c));
  if (map.some((c) => [...c].length !== 1)) fail(`${locale}: postformat ${map}`);
  // It must be that map applied character by character, and nothing else.
  const probe = Array.from({ length: 0x3000 }, (_, i) => String.fromCodePoint(i)).join("");
  const mapped = [...probe]
    .map((c) => map["0123456789,".indexOf(c)] ?? c)
    .join("");
  if (data.postformat(probe) !== mapped) fail(`${locale}: postformat is not a map`);
  return { digits: map.slice(0, 10), comma: map[10] };
}

// In the order `LONG_FORMATS` in `moment/format.rs` lists them.
const LONG_FORMATS = ["LTS", "LT", "L", "LL", "LLL", "LLLL", "l", "ll", "lll", "llll"];

function longFormats(locale, data) {
  return LONG_FORMATS.map((key) => {
    const format = data.longDateFormat(key);
    if (typeof format !== "string") fail(`${locale}: no ${key}`);
    return format;
  });
}

function dayNumber(date) {
  if (date === Infinity) return "i32::MAX";
  if (date === -Infinity) return "i32::MIN";
  if (typeof date !== "string") {
    // Moment replaced the string with its local milliseconds on first use.
    return String(Math.round(moment(date).startOf("day").utc(true).valueOf() / 864e5));
  }
  const match = /^(\d{4})-(\d\d)-(\d\d)$/.exec(date) ?? fail(`era date ${date}`);
  const at = new Date(0);
  at.setUTCFullYear(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
  return String(at.getTime() / 864e5);
}

function eras(data) {
  moment.locale("en");
  const own = data._eras ?? moment.localeData("en")._eras;
  return own.map((era) => ({
    since: dayNumber(era.since),
    until: dayNumber(era.until ?? Infinity),
    // The year of `since`, which the era year is counted from.
    sinceYear: Number(
      typeof era.since === "string" ? era.since.slice(0, 4) : moment(era.since).year(),
    ),
    offset: era.offset,
    name: era.name,
    narrow: era.narrow,
    abbr: era.abbr,
  }));
}

// ---- Writing Rust ---------------------------------------------------------

function str(text) {
  let written = "";
  for (const c of text) {
    if (c === '"' || c === "\\") written += `\\${c}`;
    else if (c !== " " && /[\p{Cc}\p{Cf}\p{Z}\p{Co}\p{Cn}]/u.test(c)) {
      written += `\\u{${c.codePointAt(0).toString(16)}}`;
    } else written += c;
  }
  return `"${written}"`;
}

const strs = (list) => `[${list.map(str).join(", ")}]`;

// One `static` per distinct value, named by kind in the order first met.
const tables = new Map();
const counts = new Map();
const declarations = [];
function shared(kind, type, value) {
  const key = `${type}=${value}`;
  let name = tables.get(key);
  if (!name) {
    const number = counts.get(kind) ?? 0;
    counts.set(kind, number + 1);
    name = `${kind}_${number}`;
    tables.set(key, name);
    declarations.push(`static ${name}: ${type} = ${value};`);
  }
  // A table that is already a slice is named as it is.
  return type.startsWith("&") ? name : `&${name}`;
}

function namesTable(kind, count, { rule, forms }) {
  return shared(
    kind,
    `Names<${count}>`,
    `Names { rule: WordForm::${rule}, forms: &[${forms.map(strs).join(", ")}] }`,
  );
}

const locales = moment.locales().slice().sort();
const records = locales.map((locale) => {
  moment.locale(locale);
  const data = moment.localeData(locale);
  if (locale !== locale.toLowerCase()) fail(`${locale}: not lower case`);

  const ordinals = ORDINALS.map((kind) => {
    const { period, end, runs } = ordinal(locale, data, kind);
    const written = runs
      .map(
        ([start, [before, after, numbered]]) =>
          `(${start}, ${shared("AFFIX", "Affix", `Affix { before: ${str(before)}, after: ${str(after)}, numbered: ${numbered} }`)})`,
      )
      .join(", ");
    return shared(
      "ORDINAL",
      "Ordinal",
      `Ordinal { runs: &[${written}], end: ${end}, period: ${period} }`,
    );
  });

  const short = (method) => {
    if (Object.hasOwn(data, method) || !Array.isArray(data[`_${method}`])) {
      fail(`${locale}: ${method} is not a table`);
    }
    return shared("WEEK", "[&str; 7]", strs(data[`_${method}`]));
  };

  const meridiemRuns = meridiem(data)
    .map(([at, upper, lower]) => `(${at}, ${str(upper)}, ${str(lower)})`)
    .join(", ");
  const { digits, comma } = postformat(locale, data);
  const eraList = eras(data)
    .map(
      (e) =>
        `Era { since: ${e.since}, until: ${e.until}, since_year: ${e.sinceYear}, offset: ${e.offset}, name: ${str(e.name)}, narrow: ${str(e.narrow)}, abbr: ${str(e.abbr)} }`,
    )
    .join(", ");

  return `    LocaleData {
        name: ${str(locale)},
        months: ${namesTable("MONTHS", 12, names(locale, data, "months", 12))},
        months_short: ${namesTable("MONTHS", 12, names(locale, data, "monthsShort", 12))},
        weekdays: ${namesTable("WEEKDAYS", 7, names(locale, data, "weekdays", 7))},
        weekdays_short: ${short("weekdaysShort")},
        weekdays_min: ${short("weekdaysMin")},
        week: WeekRule { dow: ${data._week.dow}, doy: ${data._week.doy} },
        long_formats: ${shared("LONG", "[&str; 10]", strs(longFormats(locale, data)))},
        ordinals: [${ordinals.join(", ")}],
        meridiem: ${shared("MERIDIEM", "&[(u16, &str, &str)]", `&[${meridiemRuns}]`)},
        digits: ${shared("DIGITS", "[char; 10]", `[${digits.map((d) => `'${d}'`).join(", ")}]`)},
        comma: '${comma}',
        eras: ${shared("ERAS", "&[Era]", `&[${eraList}]`)},
    },`;
});

const header = [
  `Generated by \`node scripts/moment/generate.mjs\` from moment@${version}.`,
  "Do not edit.",
  "",
  "The locale data is Moment.js's, under its licence:",
  "",
  ...licence.trimEnd().split("\n"),
]
  .map((line) => `// ${line}`.trimEnd())
  .join("\n");

writeFileSync(
  output,
  `${header}

use super::forms::WordForm;
use super::locale::{Affix, Era, LocaleData, Names, Ordinal, WeekRule};

${declarations.join("\n")}

/// Every locale, sorted by name.
pub(super) static LOCALES: [LocaleData; ${records.length}] = [
${records.join("\n")}
];
`,
);
console.log(`${records.length} locales`);
