import { assert } from "./assert.js";

function refColumn(src) {
    try {
        (0, eval)(src);
    } catch (e) {
        const m = /<input>:(\d+):(\d+)/.exec(e.stack);
        if (m)
            return +m[2];
    }
    return -1;
}

assert(refColumn("x"), 1);
assert(refColumn("   missingGlobal"), 4);
assert(refColumn("let a=1; alsoMissing"), 10);
