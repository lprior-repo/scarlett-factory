import * as std from "qjs:std";
import { assert } from "./assert.js";

globalThis.leaked = null;

(function () {
    let g;
    function* gen() {
        const o = {};
        o.g = g;
        globalThis.leaked = () => o;
        yield;
    }
    g = gen();
    g.next();
    g = null;
})();

std.gc();

const o = leaked();
assert(o.g !== null && o.g !== undefined);
o.g.next();
