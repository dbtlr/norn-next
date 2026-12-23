// Writes crates/norn-config/tests/fixtures/moment/known_answers.json from
// Moment.js itself: what the formatter's tests compare against.
//
//   npm ci --prefix scripts/moment && node scripts/moment/known_answers.mjs
//
// The fixture holds `en` in full over a list of instants, a readable sample of
// every locale, and one digest per locale and group over the group's formats
// and instants. To read a digest's difference, write every line of it and hand
// the file to the test:
//
//   node scripts/moment/known_answers.mjs --full de > /path/to/de.jsonl
//   NORN_MOMENT_FULL=/path/to/de.jsonl cargo test -p norn-config --lib moment
//
// `--full all` writes every locale. `--random N [seed]` writes N cases for
// every locale in the same shape: formats put together from tokens, brackets,
// escapes and punctuation, over instants from years 0 to 9999.
//
// No build, test or CI step runs this.

import { mkdirSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const bundle = require.resolve("moment/min/moment-with-locales.js");
const { version } = require("moment/package.json");
const output = new URL(
  "../../crates/norn-config/tests/fixtures/moment/known_answers.json",
  import.meta.url,
);

// ---- Instants -------------------------------------------------------------

// One Moment per zone: Moment turns an era's dates into instants of whatever
// zone first asks and keeps them, so an instance serves one zone, as a process
// does.
const zones = new Map();

/** The Moment of `zone`, with the zone set. */
function inZone(zone) {
  process.env.TZ = zone;
  if (!zones.has(zone)) {
    delete require.cache[bundle];
    zones.set(zone, require(bundle));
  }
  return zones.get(zone);
}

/** A moment at a local time in `zone`, with the zone set while it is read. */
function at(zone, year, month, day, hour = 0, minute = 0, second = 0, millisecond = 0) {
  const moment = inZone(zone);
  const date = new Date(2000, 0, 1);
  date.setFullYear(year, month - 1, day);
  date.setHours(hour, minute, second, millisecond);
  return moment(date);
}

/** `[zone, year, month, day, hour, minute, second, ms, offset]` as read. */
function instant(zone, ...parts) {
  const m = at(zone, ...parts);
  return [
    zone,
    m.year(),
    m.month() + 1,
    m.date(),
    m.hours(),
    m.minutes(),
    m.seconds(),
    m.milliseconds(),
    m.utcOffset(),
  ];
}

function read(i) {
  const [zone, ...parts] = i;
  const m = at(zone, ...parts.slice(0, 7));
  if (m.utcOffset() !== parts[7] || m.hours() !== parts[3]) {
    throw new Error(`${i} does not read back`);
  }
  return m;
}

const utc = (...parts) => instant("UTC", ...parts);

/** Instants `en` answers in full. */
const EN_INSTANTS = [
  utc(2024, 2, 28, 23, 59, 59, 999),
  utc(2024, 2, 29),
  utc(2000, 2, 29, 12),
  utc(1900, 2, 28, 12, 0, 0, 1),
  utc(2100, 3, 1, 11, 59, 59, 5),
  utc(2026, 12, 31, 23, 59, 59, 500),
  utc(2027, 1, 1),
  utc(2024, 12, 29, 0, 30),
  utc(2024, 12, 30, 1, 2, 3, 45),
  utc(2025, 1, 1, 9, 5, 7, 70),
  utc(2015, 12, 28, 15),
  utc(2016, 1, 3, 18),
  utc(2020, 12, 31, 22),
  utc(2021, 1, 3, 21),
  utc(2021, 1, 4, 13, 7, 9, 45),
  utc(2023, 12, 31, 12, 0),
  utc(2026, 1, 1, 0, 0),
  utc(2026, 5, 11, 12, 30, 45, 678),
  utc(2026, 8, 22, 4, 4, 4, 4),
  utc(1969, 12, 31, 23, 59, 59, 500),
  utc(1960, 5, 5, 5, 5, 5, 50),
  utc(1000, 1, 1),
  utc(999, 7, 4, 7, 4),
  utc(99, 12, 31, 23),
  utc(45, 3, 15, 3, 15),
  utc(1, 1, 1),
  utc(0, 12, 31),
  utc(0, 1, 1),
  utc(9999, 12, 31, 23, 59, 59, 999),
  instant("Asia/Kolkata", 2026, 10, 1, 9, 30, 15, 120),
  instant("America/St_Johns", 2026, 1, 15, 8, 45),
  instant("America/St_Johns", 2026, 6, 15, 20, 45),
  instant("Pacific/Chatham", 2026, 7, 1, 6),
  instant("Etc/GMT+12", 2026, 7, 1, 23, 1),
  instant("Etc/GMT-14", 2026, 7, 1, 1),
  instant("America/New_York", 2026, 3, 8, 1, 59, 59),
  instant("America/New_York", 2026, 3, 8, 3, 0, 0),
  instant("America/New_York", 2026, 11, 1, 0, 59),
  instant("America/New_York", 2026, 11, 1, 2, 0),
  instant("Europe/Berlin", 2026, 10, 25, 1, 59),
  instant("Europe/Berlin", 2026, 10, 25, 3, 0),
  instant("Australia/Lord_Howe", 2026, 4, 5, 3, 0),
];

// ---- Formats --------------------------------------------------------------

// Every token Moment formats, one per format.
const TOKENS = (
  "M Mo MM MMM MMMM Q Qo D Do DD DDD DDDo DDDD d do dd ddd dddd e E eHHmm " +
  "w wo ww W Wo WW Y YY YYYY YYYYY YYYYYY y yo yy yyy yyyy N NN NNN NNNN NNNNN " +
  "gg gggg ggggg GG GGGG GGGGG A a H HH h hh k kk hmm hmmss Hmm Hmmss m mm s ss " +
  "S SS SSS SSSS SSSSS SSSSSS SSSSSSS SSSSSSSS SSSSSSSSS z zz Z ZZ X x " +
  "LT LTS L LL LLL LLLL l ll lll llll"
).split(" ");

// Brackets, escapes, literals, and runs a token splits.
const FORMS = [
  "YYYY-MM-DD",
  "YYYY-MM-DDTHH:mm:ss.SSSZ",
  "[today is] dddd",
  "[]",
  "[YYYY]",
  "[a]b]",
  "[[YYYY]]",
  "[unclosed YYYY",
  "YYYY]",
  "\\Y",
  "\\YYYY",
  "\\[YYYY]",
  "\\[LT]",
  "[\\LT]",
  "\\LT",
  "\\L",
  "\\e",
  "\\eHHmm",
  "\\\\YYYY",
  "\\",
  "YYYY\\",
  "[back\\slash]",
  "[|]",
  "w|W|",
  "YYY",
  "YYYYYYY",
  "g G ggg GGG",
  "ddddd",
  "DDDDD",
  "MMMMM",
  "SSSSSSSSSS",
  "hhh:mmm:sss",
  "Hm hmmm",
  "ZZZ zzz",
  "LLLLL lllll LTSS",
  "Do[ of ]MMMM",
  "[1,234.5 and ] 0,9",
  "line\nbreak\r.",
  "né 😀 ü — Q",
  "  spaced  ",
  "b c f i j n o p q r t u v ?!.-_/:",
];

const EN_FORMATS = [...TOKENS, ...FORMS];

// Every form pattern of the locales, matched and missed.
const WORDS = [
  "MMMM",
  "MMM",
  "dddd",
  "ddd dd",
  "D MMMM",
  "D. MMMM",
  "DD MMMM",
  "Do MMMM",
  "DD. MMMM",
  "Do, MMMM",
  "D, MMM",
  "D [de] MMMM",
  "D [de], MMMM",
  "D MMM",
  "D-MMM-YYYY",
  "-MMM-",
  "-MMMM-",
  "MMMM D",
  "MMM Do",
  "MMMM [de] D",
  "MMMM, D",
  "[D] MMMM",
  "DD[.] MMMM",
  "D\nMMMM",
  "dddd HH:mm",
  "dddd, D MMMM",
  "[в] dddd",
  "[В]dddd",
  "[у] dddd",
  "[Ў] dddd",
  "[у мінулую] dddd",
  "[ у наступную ] dddd",
  "[в прошлую] dddd",
  "[в следующую]  dddd",
  "[в эту] dddd",
  "[минулої] dddd",
  "[наступної ] dddd",
  "[x] dddd",
  "[წინა] dddd",
  "[შემდეგ] dddd",
];

const LOCALIZED = ["LT", "LTS", "L", "LL", "LLL", "LLLL", "l", "ll", "lll", "llll"];

function days(from, count) {
  return Array.from({ length: count }, (_, i) => utc(from[0], from[1], from[2] + i, 12));
}

const GROUPS = {
  // Every day of a leap year, and the days around the turn of other years.
  calendar: {
    formats: [
      "M Mo MM Q Qo D Do DD DDD DDDo DDDD",
      "d do dd ddd dddd e E",
      "w wo ww W Wo WW gg gggg GG GGGG",
    ],
    instants: [
      ...days([2024, 1, 1], 366),
      ...[2015, 2016, 2017, 2018, 2019, 2020, 2021, 2022, 2025, 2026, 2027, 2028, 2032].flatMap(
        (year) => days([year, 12, 22], 20),
      ),
      utc(0, 1, 1),
      utc(0, 1, 2),
      utc(9999, 12, 31),
    ],
  },
  // Years, eras and their ordinals.
  years: {
    formats: ["Y YY YYYY YYYYY YYYYYY", "y yo yy yyyy", "N NNNN NNNNN", "gg ggggg GG GGGGG"],
    instants: [
      ...Array.from({ length: 130 }, (_, i) => utc(i, 6, 15, 12)),
      ...[
        [199, 6, 15], [1000, 6, 15], [1872, 12, 31], [1873, 1, 1], [1900, 6, 15], [1912, 7, 29],
        [1912, 7, 30], [1926, 12, 24], [1926, 12, 25], [1989, 1, 7], [1989, 1, 8], [2001, 6, 15],
        [2011, 6, 15], [2019, 4, 30], [2019, 5, 1], [2020, 6, 15], [2101, 6, 15], [2999, 6, 15],
        [9999, 6, 15],
      ].map(([y, m, d]) => utc(y, m, d, 12)),
    ],
  },
  // Every minute of a day: the meridiem words and the hours.
  minutes: {
    formats: ["A a H HH h hh k kk m mm hmm Hmm"],
    instants: Array.from({ length: 1440 }, (_, i) => utc(2026, 3, 5, Math.floor(i / 60), i % 60)),
  },
  // Each month and weekday, under every word-form pattern and localized format.
  words: {
    formats: [...WORDS, ...LOCALIZED, "[1,234.5] 0,9 X x ZZ", "LT, LTS; L"],
    instants: Array.from({ length: 12 }, (_, month) =>
      utc(2026, month + 1, 3 + ((month * 3) % 7), (month * 2 + 1) % 24, 5, 9, 45),
    ),
  },
  weekdays: {
    formats: [...WORDS.filter((w) => w.includes("dd")), "LLLL", "llll"],
    instants: days([2026, 1, 4], 7),
  },
};

/** A small seeded generator (mulberry32), so a run can be repeated. */
function random(seed) {
  let state = seed >>> 0;
  return (below) => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return Math.floor((((t ^ (t >>> 14)) >>> 0) / 4294967296) * below);
  };
}

const PIECES = [
  ...TOKENS,
  ..." []\\'.,-/:|wWYgGhHeLlTSoDMdQ019\n",
  "[в]", "[у]", "[x]", "[de]", "[,]", "[минулої]", "[წინა]", " D ", " MMMM ", " dddd ",
];

const ZONES = [
  "UTC", "Asia/Kolkata", "America/St_Johns", "America/New_York", "Europe/Berlin",
  "Pacific/Chatham", "Etc/GMT+12", "Etc/GMT-14",
];

function randomCase(pick) {
  const format = Array.from({ length: 1 + pick(8) }, () => PIECES[pick(PIECES.length)]).join("");
  // Offsets of named zones are whole minutes only from the last century on.
  const modern = pick(2) === 0;
  const zone = modern ? ZONES[pick(ZONES.length)] : "UTC";
  const year = modern ? 1980 + pick(80) : pick(10000);
  const parts = [year, 1 + pick(12), 1 + pick(31), pick(24), pick(60), pick(60), pick(1000)];
  return [format, instant(zone, ...parts)];
}

// Formats no one wrote by hand, so the tokenizer and the word-form patterns
// meet runs of text the lists above do not hold.
const mixed = random(20);
GROUPS.mixed = {
  formats: Array.from({ length: 150 }, () => randomCase(mixed)[0]).filter(
    (format) => format.replace(/[\n\r]/g, "") !== "",
  ),
  instants: [utc(2026, 1, 5, 13, 7, 9, 45), utc(1999, 11, 28, 0, 30)],
};

const SAMPLE_FORMATS = ["LLLL", "Do MMMM, dddd", "D MMM ddd dd a", "wo/gggg, DDDo, yo"];
const SAMPLE = utc(2026, 1, 5, 13, 7, 9, 45);

// ---- Writing --------------------------------------------------------------

function write(locale, format, i) {
  const m = read(i);
  m.locale(locale);
  return m.format(format);
}

/** FNV-1a, 64 bits, over each answer and a line break. */
function digest(answers) {
  let hash = 0xcbf29ce484222325n;
  for (const answer of answers) {
    for (const byte of Buffer.from(`${answer}\n`, "utf8")) {
      hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
    }
  }
  return hash.toString(16).padStart(16, "0");
}

/** A group's answers: each format over each instant. */
function answers(locale, { formats, instants }) {
  const moments = instants.map((i) => read(i).locale(locale));
  return formats.flatMap((format) =>
    moments.map((m, i) => {
      // The zone an instant was read in decides what an era's day is.
      process.env.TZ = instants[i][0];
      return m.format(format);
    }),
  );
}

const locales = inZone("UTC").locales().slice().sort();

if (process.argv[2] === "--random") {
  const pick = random(Number(process.argv[4] ?? 1));
  for (const locale of locales) {
    for (let n = 0; n < Number(process.argv[3]); n++) {
      const [format, i] = randomCase(pick);
      // Moment reads an empty format as its default one.
      if (format.replace(/[\n\r]/g, "") === "") continue;
      process.stdout.write(`${JSON.stringify([locale, format, i, write(locale, format, i)])}\n`);
    }
  }
} else if (process.argv[2] === "--full") {
  const wanted = process.argv[3] === "all" ? locales : [process.argv[3]];
  const all = { ...GROUPS, en: { formats: EN_FORMATS, instants: EN_INSTANTS } };
  for (const locale of wanted) {
    for (const group of Object.values(all)) {
      const lines = [];
      const written = answers(locale, group);
      group.formats.forEach((format, f) =>
        group.instants.forEach((i, n) =>
          lines.push(JSON.stringify([locale, format, i, written[f * group.instants.length + n]])),
        ),
      );
      process.stdout.write(`${lines.join("\n")}\n`);
    }
  }
} else {
  const fixture = {
    source: `moment@${version}, written by node scripts/moment/known_answers.mjs`,
    en_formats: EN_FORMATS,
    en: EN_INSTANTS.map((i) => ({ at: i, answers: EN_FORMATS.map((f) => write("en", f, i)) })),
    groups: GROUPS,
    sample_formats: SAMPLE_FORMATS,
    sample_at: SAMPLE,
    locales: locales.map((locale) => ({
      name: locale,
      sample: SAMPLE_FORMATS.map((format) => write(locale, format, SAMPLE)),
      digests: Object.fromEntries(
        Object.entries(GROUPS).map(([name, group]) => [name, digest(answers(locale, group))]),
      ),
    })),
  };
  mkdirSync(new URL(".", output), { recursive: true });
  // One entry to a line, so a change reads as the entries it touches.
  const lines = Object.entries(fixture).map(([key, value]) => {
    const written =
      key === "en" || key === "locales"
        ? `[\n${value.map((entry) => JSON.stringify(entry)).join(",\n")}\n]`
        : JSON.stringify(value);
    return `${JSON.stringify(key)}: ${written}`;
  });
  writeFileSync(output, `{\n${lines.join(",\n")}\n}\n`);
  console.log(`${locales.length} locales, ${EN_INSTANTS.length} en instants`);
}
