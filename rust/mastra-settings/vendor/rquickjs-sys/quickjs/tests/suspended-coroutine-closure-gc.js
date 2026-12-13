import * as std from "qjs:std";
import { assert } from "./assert.js";

globalThis.leaked = null;

(function () {
    async function step() {
        const d = Promise.withResolvers();
        globalThis.leaked = () => d;
        await d.promise;
    }
    step();
})();

std.gc();

const d = leaked();
assert(typeof d.resolve, "function");
