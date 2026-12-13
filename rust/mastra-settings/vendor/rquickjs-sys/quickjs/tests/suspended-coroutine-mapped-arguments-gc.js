import * as std from "qjs:std";
import { assert } from "./assert.js";

globalThis.leaked = null;

const AsyncFunction = (async function () {}).constructor;
const step = AsyncFunction("a", `
    globalThis.leaked = () => arguments;   // escapes, capturing the frame
    const d = Promise.withResolvers();
    await d.promise;                       // suspend; never resolved
`);
step(123);

std.gc();

assert(leaked()[0], 123);
