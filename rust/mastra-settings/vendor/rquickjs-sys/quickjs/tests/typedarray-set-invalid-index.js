import { assert } from "./assert.js";

{
    let coerced = 0;
    const value = { valueOf() { coerced++; return 1; } };
    const ta = new Int32Array(10);
    assert(Reflect.set(ta, 100, value, "not an object"), true);
    assert(coerced, 0);
}

{
    let coerced = 0;
    const value = { valueOf() { coerced++; return 1; } };
    const ta = new Int32Array(10);
    assert(Reflect.set(ta, 100, value, {}), true);
    assert(coerced, 0);
}

{
    let coerced = 0;
    const value = { valueOf() { coerced++; return 1n; } };
    const ta = new BigInt64Array(10);
    assert(Reflect.set(ta, 100, value, {}), true);
    assert(coerced, 0);
}

{
    let coerced = 0;
    const value = { valueOf() { coerced++; return 1; } };
    const ta = new Int32Array(10);
    assert(Reflect.set(ta, 100, value, ta), true);
    assert(coerced, 1);
}

{
    const ta = new Int32Array(4);
    assert(Reflect.set(ta, 2, 42, ta), true);
    assert(ta[2], 42);
}
