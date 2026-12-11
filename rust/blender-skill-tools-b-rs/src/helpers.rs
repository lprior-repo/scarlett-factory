use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::py::{
    Block, Expr, boolean, call, comp, int, kw, list, name, none, pos, s, ternary, tuple,
};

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

pub fn object_mode(b: &mut Block) {
    let active = name("bpy")
        .attr("context")
        .attr("view_layer")
        .attr("objects")
        .attr("active");
    b.set("_ob", active);
    b.if_(
        name("_ob").and(name("_ob").attr("mode").ne(s("OBJECT"))),
        |t| {
            t.expr(
                name("bpy")
                    .attr("ops")
                    .attr("object")
                    .method("mode_set", vec![kw("mode", s("OBJECT"))]),
            );
        },
    );
}

pub fn select_objects(b: &mut Block, var: &str, names: &[String], types: &[&str]) {
    let type_cond = (!types.is_empty()).then(|| {
        name("o")
            .attr("type")
            .in_(tuple(types.iter().map(|t| s(t)).collect()))
    });
    if names.is_empty() {
        b.set(
            "_pool",
            comp(
                name("o"),
                name("o"),
                name("bpy").attr("context").attr("scene").attr("objects"),
                type_cond,
            ),
        );
        b.set(
            "_sel",
            comp(
                name("o"),
                name("o"),
                name("_pool"),
                Some(name("o").method("select_get", vec![])),
            ),
        );
        b.set(
            var,
            name("_sel").or(comp(
                name("o"),
                name("o"),
                name("_pool"),
                Some(name("o").method("visible_get", vec![])),
            )),
        );
    } else {
        let wanted = list(names.iter().map(|n| s(n)).collect());
        b.set(
            "_missing",
            comp(
                name("n"),
                name("n"),
                wanted.clone(),
                Some(
                    name("n")
                        .in_(name("bpy").attr("data").attr("objects"))
                        .not(),
                ),
            ),
        );
        b.if_(name("_missing"), |t| {
            t.raise(call(
                "KeyError",
                vec![pos(
                    s("objects not found: ").add(call("str", vec![pos(name("_missing"))]))
                )],
            ));
        });
        b.set(
            var,
            comp(
                name("bpy").attr("data").attr("objects").at(name("n")),
                name("n"),
                wanted,
                None,
            ),
        );
    }
}

pub fn def_mesh_tris(b: &mut Block) {
    b.def("_mesh_tris", &["ob", "evaluated"], |d| {
        d.if_else(
            name("evaluated"),
            |t| {
                t.set(
                    "_eo",
                    name("ob").method(
                        "evaluated_get",
                        vec![pos(name("bpy")
                            .attr("context")
                            .method("evaluated_depsgraph_get", vec![]))],
                    ),
                );
                t.set("_me", name("_eo").method("to_mesh", vec![]));
                t.expr(name("_me").method("calc_loop_triangles", vec![]));
                t.set(
                    "_n",
                    call("len", vec![pos(name("_me").attr("loop_triangles"))]),
                );
                t.expr(name("_eo").method("to_mesh_clear", vec![]));
                t.ret(name("_n"));
            },
            |f| {
                f.set("_me", name("ob").attr("data"));
                f.expr(name("_me").method("calc_loop_triangles", vec![]));
                f.ret(call("len", vec![pos(name("_me").attr("loop_triangles"))]));
            },
        );
    });
}

pub fn save_blend(b: &mut Block, path: &str) {
    b.expr(name("bpy").attr("ops").attr("wm").method(
        "save_as_mainfile",
        vec![kw(
                    "filepath",
                    name("bpy").attr("path").method("abspath", vec![pos(s(path))]),
                )],
    ));
}

pub fn abspath(raw: &str, blend: Option<&Path>) -> Result<PathBuf> {
    let Some(rest) = raw.strip_prefix("//") else {
        return Ok(PathBuf::from(raw));
    };
    let base = match blend {
        Some(b) => std::path::absolute(b)?
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default(),
        None => std::env::current_dir()?,
    };
    Ok(base.join(rest))
}

pub fn def_ctx(b: &mut Block) {
    b.def("_ctx", &["ob"], |d| {
        d.ret(name("bpy").attr("context").method(
            "temp_override",
            vec![
                kw("object", name("ob")),
                kw("active_object", name("ob")),
                kw("selected_objects", list(vec![name("ob")])),
                kw("selected_editable_objects", list(vec![name("ob")])),
            ],
        ));
    });
}

pub fn first_or_none(seq: Expr) -> Expr {
    call("next", vec![pos(call("iter", vec![pos(seq)])), pos(none())])
}

pub fn select_only(b: &mut Block, objs: &str) {
    b.for_(
        name("_o"),
        name("bpy")
            .attr("context")
            .attr("view_layer")
            .attr("objects"),
        |g| {
            g.expr(name("_o").method("select_set", vec![pos(boolean(false))]));
        },
    );
    b.for_(name("_o"), name(objs), |g| {
        g.expr(name("_o").method("select_set", vec![pos(boolean(true))]));
    });
    b.assign(
        name("bpy")
            .attr("context")
            .attr("view_layer")
            .attr("objects")
            .attr("active"),
        ternary(name(objs), name(objs).at(int(0)), none()),
    );
}
