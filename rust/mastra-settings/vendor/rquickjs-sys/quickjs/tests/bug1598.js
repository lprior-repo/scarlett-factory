import { assert, assertThrows } from "./assert.js";

assert(new RegExp("[\\q{\\-}]", "v").test("-"), true);
assert(new RegExp("[\\q{\\&}]", "v").test("&"), true);
assert(new RegExp("[\\q{\\!}]", "v").test("!"), true);
assert(new RegExp("[\\q{\\#}]", "v").test("#"), true);
assert(new RegExp("[\\q{\\%}]", "v").test("%"), true);
assert(new RegExp("[\\q{\\,}]", "v").test(","), true);
assert(new RegExp("[\\q{\\:}]", "v").test(":"), true);
assert(new RegExp("[\\q{\\;}]", "v").test(";"), true);
assert(new RegExp("[\\q{\\<}]", "v").test("<"), true);
assert(new RegExp("[\\q{\\=}]", "v").test("="), true);
assert(new RegExp("[\\q{\\>}]", "v").test(">"), true);
assert(new RegExp("[\\q{\\@}]", "v").test("@"), true);
assert(new RegExp("[\\q{\\`}]", "v").test("`"), true);
assert(new RegExp("[\\q{\\~}]", "v").test("~"), true);

assertThrows(SyntaxError, () => new RegExp("\\-", "v").test("-"));
assertThrows(SyntaxError, () => new RegExp("\\%", "v").test("%"));
assertThrows(SyntaxError, () => new RegExp("[\\&]", "u").test("&"));