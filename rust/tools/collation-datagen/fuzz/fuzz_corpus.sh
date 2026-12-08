#!/usr/bin/env bash
# Writes the seeded 300k-row localeCompare corpus (Node 20 ICU 78.2 oracle) to <out.tsv>.
# Row: left<TAB>right<TAB>sign<TAB>class. Verify with fuzz/verify.sh.
# Usage: fuzz_corpus.sh <out.tsv> [node]
set -euo pipefail
out="${1:?usage: fuzz_corpus.sh <out.tsv> [node]}"
node_bin="${2:-node}"
OUT="$out" "$node_bin" - <<'JS'
let s = 0x9e3779b9;
const rnd = () => { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; return s / 4294967296; };
const pick = a => a[Math.floor(rnd() * a.length)];
const pools = {
  han: () => String.fromCodePoint(0x4e00 + Math.floor(rnd() * 20900)),
  extb: () => String.fromCodePoint(0x20000 + Math.floor(rnd() * 4000)),
  mark: () => String.fromCodePoint(0x300 + Math.floor(rnd() * 112)),
  latin: () => pick(['a', 'A', 'b', 'B', 'z', 'Z', 'é', 'É', 'e', 'ö', 'ß', 'ñ', '0', '9', '-', ' ', 'a\u0301']),
  kana: () => String.fromCodePoint(0x3041 + Math.floor(rnd() * 86)),
  hangul: () => String.fromCodePoint(0xac00 + Math.floor(rnd() * 11172)),
  emoji: () => pick(['😀', '🇦', '🇧', '❤', '©']),
  fw: () => String.fromCodePoint(0xff01 + Math.floor(rnd() * 94)),
};
const cats = {
  mixed: ['han', 'extb', 'mark', 'latin', 'kana', 'hangul', 'emoji', 'fw'],
  han: ['han'], extb_vs_bmp: ['extb', 'han'], mark: ['mark', 'latin'], marks_only: ['mark'],
};
const plan = [['mixed', 150000], ['han', 40000], ['extb_vs_bmp', 30000], ['mark', 20000], ['marks_only', 10000], ['mixed', 50000]];
const gen = c => { const n = 1 + Math.floor(rnd() * 4); let o = ''; for (let i = 0; i < n; i++) o += pools[pick(cats[c])](); return o; };
const lines = [];
for (const [c, n] of plan) for (let i = 0; i < n; i++) {
  const a = gen(c); let b = gen(c);
  if ((c === 'mark' || c === 'marks_only') && rnd() < 0.5) b = a.slice(0, 1) + pools.mark();
  const cls = c === 'han' ? 'han' : c === 'extb_vs_bmp' ? 'extb' : c;
  lines.push([a, b, Math.sign(a.localeCompare(b)), cls].join('\t'));
}
require('fs').writeFileSync(process.env.OUT, lines.join('\n') + '\n');
console.log(lines.length);
JS
