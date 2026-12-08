// Records Node's default localeCompare (ICU root collation) for every ordered pair of the ids below.
// Usage: node collation-record.mjs <out.jsonl>
import fs from "fs";

const ids = [
  "alpha", "Alpha", "ALPHA", "beta", "Beta", "a", "A", "b", "B", "é", "e", "E", "è", "f", "z", "Z", "zeta",
  "a1", "a10", "a2", "a-1", "a_1", "a.1", "a b", "ab", "a-b", "a_b", "a.b", "x-y", "x_y", "xy", "über", "uber", "Uber",
  "10", "9", "1", "01", "_hidden", "-dash", "ö", "o", "O", "ō", "Ω", "ω", "ß", "ss", "æ", "ae", "ñ", "n", "N", "plugin-2",
  "plugin-10", "Plugin-1", "中文", "日本", "λ", "Ä", "ä", "a!", "a?", "a#",
];
const lines = [];
for (const a of ids) for (const b of ids) lines.push(JSON.stringify({ a, b, cmp: Math.sign(a.localeCompare(b)) }));
fs.writeFileSync(process.argv[2], `${lines.join("\n")}\n`);
console.log(`wrote ${lines.length} pairs; node ${process.version} icu ${process.versions.icu} cldr ${process.versions.cldr}`);
