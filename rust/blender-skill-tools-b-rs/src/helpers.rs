//! Blender-side definitions shared by every emitted program (the former `_bpyx` module).
//! Only helpers that a ported skill actually calls are emitted.

use crate::py::{Block, boolean, call, kw, name, pos, s, tuple};

/// Definitions every program starts with: `_emit`, which prints the single marked JSON line.
pub fn prelude() -> Block {
    let mut b = Block::new();
    b.def("_emit", &["d"], |d| {
        d.expr(call(
            "print",
            vec![
                pos(s("@@JSON@@").add(call(
                    "json.dumps",
                    vec![
                        pos(name("d")),
                        kw("separators", tuple(vec![s(","), s(":")])),
                        kw("default", name("str")),
                    ],
                ))),
                kw("flush", boolean(true)),
            ],
        ));
        d.ret(name("d"));
    });
    b
}
