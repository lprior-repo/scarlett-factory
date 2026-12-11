import { assert } from "./assert.js"
const ref = new WeakRef({})
const val = ref.deref()
assert(val, undefined)
