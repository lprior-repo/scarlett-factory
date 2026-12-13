import { assert, assertArrayEquals } from "./assert.js";

{
    const arr = await Array.fromAsync([10, 20, 30]);
    assertArrayEquals(Object.keys(arr), ["0", "1", "2"]);
    const d = Object.getOwnPropertyDescriptor(arr, 0);
    assert(d.enumerable, true);
    assert(d.writable, true);
    assert(d.configurable, true);
}

{
    const iter = { async *[Symbol.asyncIterator]() { yield "a"; yield "b"; } };
    const arr = await Array.fromAsync(iter);
    assertArrayEquals(Object.keys(arr), ["0", "1"]);
    assert(Object.getOwnPropertyDescriptor(arr, 0).enumerable, true);
}
