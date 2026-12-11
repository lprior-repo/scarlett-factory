#!/usr/bin/env node
// Writes rust/mastra-om/src/observe/zone_footers.rs: each zone's offset rule from 2038-01-01 through 2400-01-01, read from
// the ICU that @mastra/memory's dist formats with (Node's Intl), not from host tzdata.
//
// Each zone is either a POSIX-style footer whose expansion must equal the ICU transitions exactly over the window, or,
// when no footer fits (a date that moves with a calendar, such as Ramadan), an explicit transition list (ZONE_TRANSITIONS)
// for 2038-01-01 through 2100-01-01 plus the footer that fits ICU from 2100-01-01 on.
//
// Footer dates are `Mm.w.d` (POSIX: weekday d of week w, 5 = last) or `Mm>dd.d` (weekday d on or after day dd).
//
// Usage: node gen-zone-footers.mjs <existing zone_footers.rs, for the zone names> > src/observe/zone_footers.rs

import { readFileSync } from "node:fs";

const DAY = 86400; // seconds
const FIT = { start: Date.UTC(2038, 0, 1) / 1000, end: Date.UTC(2400, 0, 1) / 1000 };
const EXPLICIT_END = Date.UTC(2100, 0, 1) / 1000;
const TAIL = { start: EXPLICIT_END, end: FIT.end };

const source = readFileSync(process.argv[2], "utf8");
const zones = [...source.matchAll(/^    \("([^"]+)", "[^"]*"\),$/gm)].map((m) => m[1]);
const only = process.env.ZONES ? new Set(process.env.ZONES.split(",")) : null;

const mod = (a, n) => ((a % n) + n) % n;
const yearOf = (seconds) => new Date(seconds * 1000).getUTCFullYear();
const monthLength = (year, month) => new Date(Date.UTC(year, month, 0)).getUTCDate();
const byName = (a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0);

// Offset in seconds east of UTC at `seconds`, from ICU's wall clock.
function offsetter(zone) {
  const format = new Intl.DateTimeFormat("en-US", {
    timeZone: zone,
    hourCycle: "h23",
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "numeric",
    minute: "numeric",
    second: "numeric",
  });
  return (seconds) => {
    const parts = {};
    for (const { type, value } of format.formatToParts(new Date(seconds * 1000))) parts[type] = value;
    const wall = Date.UTC(+parts.year, +parts.month - 1, +parts.day, +parts.hour, +parts.minute, +parts.second) / 1000;
    return wall - seconds;
  };
}

// Every offset change in (win.start, win.end]: daily samples, each change bisected to the second. `before` is the offset
// in force just before the change, which is the clock its local time is read on.
function icuTransitions(offset, win) {
  const initial = offset(win.start);
  const list = [];
  let prev = initial;
  for (let t = win.start + DAY; t <= win.end; t += DAY) {
    const current = offset(t);
    if (current === prev) continue;
    // Invariant: offset(lo) === prev and offset(hi) === current.
    let lo = t - DAY;
    let hi = t;
    while (hi - lo > 1) {
      const mid = Math.floor((lo + hi) / 2);
      if (offset(mid) === prev) lo = mid;
      else hi = mid;
    }
    list.push({ at: hi, offset: current, before: prev });
    prev = current;
  }
  return { initial, list };
}

// A transition as POSIX writes it: weekday `weekday` of week `week` of `month`, read on the local date `shift` days before
// the one it lands on. `shift` 1 names the day before with the time past 24:00 ("last Thursday 26:00" is Friday 02:00).
function weekRule(at, clock, shift) {
  const local = at + clock;
  const day = Math.floor(local / DAY) - shift;
  const date = new Date(day * DAY * 1000);
  const dom = date.getUTCDate();
  const month = date.getUTCMonth() + 1;
  return {
    kind: "week",
    month,
    // POSIX "5" means the last such weekday, so a day whose next week leaves the month is week 5.
    week: dom + 7 > monthLength(date.getUTCFullYear(), month) ? 5 : Math.floor((dom - 1) / 7) + 1,
    weekday: date.getUTCDay(),
    time: local - day * DAY,
  };
}

// A transition as "weekday on or after day `day` of `month`", read on the local date it lands on.
function dayRule(at, clock) {
  const local = at + clock;
  const day = Math.floor(local / DAY);
  const date = new Date(day * DAY * 1000);
  return {
    kind: "day",
    month: date.getUTCMonth() + 1,
    day: date.getUTCDate(),
    weekday: date.getUTCDay(),
    time: local - day * DAY,
  };
}

// The on-or-after rule every transition entering offset `entering` follows in the window, or null when they disagree on
// month, weekday or time. The day is the earliest one seen; the expansion check below rejects a window it does not fit.
function dayModel(list, entering) {
  const rules = list.filter((t) => t.offset === entering).map((t) => dayRule(t.at, t.before));
  if (rules.length === 0) return null;
  const { month, weekday, time } = rules[0];
  if (rules.some((r) => r.month !== month || r.weekday !== weekday || r.time !== time)) return null;
  return { kind: "day", month, day: Math.min(...rules.map((r) => r.day)), weekday, time };
}

function dayCount(rule, year) {
  if (rule.kind === "day") {
    const first = Date.UTC(year, rule.month - 1, rule.day) / (DAY * 1000);
    return first + mod(rule.weekday - mod(first + 4, 7), 7); // 1970-01-01 was a Thursday.
  }
  const first = Date.UTC(year, rule.month - 1, 1) / (DAY * 1000);
  const firstWeekday = mod(first + 4, 7);
  let day = 1 + mod(rule.weekday - firstWeekday, 7) + 7 * (rule.week - 1);
  const length = monthLength(year, rule.month);
  while (day > length) day -= 7;
  return first + day - 1;
}

// The transitions a footer model produces in years [fromYear, toYear], in time order.
function footerTransitions(model, fromYear, toYear) {
  if (model.dst === null) return [];
  const list = [];
  for (let year = fromYear; year <= toYear; year += 1) {
    const start = dayCount(model.start, year) * DAY + model.start.time - model.std;
    const end = dayCount(model.end, year) * DAY + model.end.time - model.dst;
    list.push({ at: start, offset: model.dst }, { at: end, offset: model.std });
  }
  return list.sort((a, b) => a.at - b.at);
}

// Whether a footer model reproduces the ICU transitions of `win` exactly, and the offset in force at its start.
function fits(model, icu, win) {
  const expanded = footerTransitions(model, yearOf(win.start) - 1, yearOf(win.end));
  const inWindow = expanded.filter((t) => t.at > win.start && t.at <= win.end);
  const same =
    inWindow.length === icu.list.length &&
    inWindow.every((t, i) => t.at === icu.list[i].at && t.offset === icu.list[i].offset);
  const before = expanded.filter((t) => t.at <= win.start);
  const enteringOffset = before.length === 0 ? model.std : before[before.length - 1].offset;
  return same && enteringOffset === icu.initial;
}

// Fits a footer to the ICU transitions of `win`: the daylight pair in the window's first year names the rules, each tried
// as POSIX week dates (both representations of a 24:00 transition) and then as on-or-after days; the first that matches
// ICU in every year of the window is taken.
function fitFooter(icu, win) {
  if (icu.list.length === 0) return { std: icu.initial, dst: null };
  const first = yearOf(win.start);
  const inFirst = icu.list.filter((t) => yearOf(t.at) === first);
  if (inFirst.length !== 2 || inFirst[0].offset === inFirst[1].offset) return null;
  const std = Math.min(...inFirst.map((t) => t.offset));
  const dst = Math.max(...inFirst.map((t) => t.offset));
  const startAt = inFirst.find((t) => t.offset === dst);
  const endAt = inFirst.find((t) => t.offset === std);
  const candidates = [];
  for (const startShift of [0, 1]) {
    for (const endShift of [0, 1]) {
      candidates.push({
        std,
        dst,
        start: weekRule(startAt.at, std, startShift),
        end: weekRule(endAt.at, dst, endShift),
      });
    }
  }
  const startDay = dayModel(icu.list, dst);
  const endDay = dayModel(icu.list, std);
  if (startDay && endDay) candidates.push({ std, dst, start: startDay, end: endDay });
  return candidates.find((model) => fits(model, icu, win)) ?? null;
}

function posixTime(seconds) {
  const sign = seconds < 0 ? "-" : "";
  const abs = Math.abs(seconds);
  const h = Math.floor(abs / 3600);
  const m = Math.floor((abs % 3600) / 60);
  const s = abs % 60;
  let out = `${sign}${h}`;
  if (m || s) out += `:${String(m).padStart(2, "0")}`;
  if (s) out += `:${String(s).padStart(2, "0")}`;
  return out;
}

const fixedFooter = (offset) => `STD${posixTime(-offset)}`;

function footerText(model) {
  if (model.dst === null) return fixedFooter(model.std);
  const rule = (r) =>
    r.kind === "day"
      ? `M${r.month}>${r.day}.${r.weekday}/${posixTime(r.time)}`
      : `M${r.month}.${r.week}.${r.weekday}/${posixTime(r.time)}`;
  return `STD${posixTime(-model.std)}DST${posixTime(-model.dst)},${rule(model.start)},${rule(model.end)}`;
}

const footers = [];
const explicit = [];
const skipped = [];
for (const zone of zones) {
  if (only && !only.has(zone)) continue;
  let offset;
  try {
    offset = offsetter(zone);
    offset(FIT.start);
  } catch {
    skipped.push(zone);
    continue;
  }
  const model = fitFooter(icuTransitions(offset, FIT), FIT);
  if (model) {
    footers.push([zone, footerText(model)]);
    continue;
  }
  // Irregular rule: explicit transitions up to 2100, then the footer that fits ICU from 2100 on.
  const icu = icuTransitions(offset, FIT);
  const table = { initial: icu.initial, list: icu.list.filter((t) => t.at < EXPLICIT_END) };
  const tail = fitFooter(icuTransitions(offset, TAIL), TAIL);
  if (!tail) throw new Error(`${zone}: no footer fits ICU from 2100`);
  footers.push([zone, footerText(tail)]);
  explicit.push([zone, table]);
}

const lines = [
  "//! Generated by tests/fixtures/gen-zone-footers.mjs from the ICU in Node (the @mastra/memory dist). Do not edit.",
  "",
  "/// Each zone's TZ footer from 2038-01-01 (from 2100-01-01 for a zone in `ZONE_TRANSITIONS`): the rule its offsets",
  "/// follow. Sorted by name.",
  "pub static ZONE_FOOTERS: &[(&str, &str)] = &[",
];
for (const [zone, text] of footers.sort(byName)) lines.push(`    ("${zone}", "${text}"),`);
lines.push("];", "");
lines.push(
  "/// Zones whose offsets no footer expresses through 2100-01-01: `(utc ms, offset seconds)` from 2038-01-01, the first",
  "/// entry the offset entering the window, each later entry a change. Sorted by name.",
  "pub static ZONE_TRANSITIONS: &[(&str, &[(i64, i64)])] = &[",
);
for (const [zone, table] of explicit.sort(byName)) {
  const entries = [[FIT.start, table.initial], ...table.list.map((t) => [t.at, t.offset])];
  lines.push(`    ("${zone}", &[${entries.map(([at, o]) => `(${at * 1000}, ${o})`).join(", ")}]),`);
}
lines.push("];", "");
process.stdout.write(lines.join("\n"));
process.stderr.write(`footers: ${footers.length}, explicit: ${explicit.length}, skipped: ${skipped.length}\n`);
