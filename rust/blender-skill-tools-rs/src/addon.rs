//! `addon-template`: writes a Blender 4.2+ extension skeleton (manifest, package, operators, panel,
//! preferences). No Blender is needed: the files are rendered from Rust constants, so the repo
//! carries no authored Python template. Placeholders: `__ID__`, `__PREFIX__`, `__NAME__`.

use anyhow::{Result, bail};
use clap::Args;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Args)]
pub struct AddonArgs {
    /// Extension id: lowercase letters, digits and underscores; starts with a letter. Permanent.
    #[arg(long, default_value = "my_tool")]
    pub id: String,
    /// Display name in the manifest and panels.
    #[arg(long, default_value = "My Tool")]
    pub name: String,
    /// Directory to create (the package root). Existing files are overwritten.
    #[arg(long)]
    pub dest: PathBuf,
}

const MANIFEST: &str = r#"schema_version = "1.0.0"

# Unique, lowercase, underscores only. Never change it after publishing.
id = "__ID__"
version = "1.0.0"
name = "__NAME__"
tagline = "Short description without a trailing period"
maintainer = "Your Name <you@example.com>"
type = "add-on"

# website = "https://example.com/__ID__"
tags = ["Mesh", "Object"]

blender_version_min = "4.2.0"
# blender_version_max = "6.0.0"

license = ["SPDX:GPL-3.0-or-later"]
# copyright = ["2026 Your Name"]

# platforms = ["windows-x64", "macos-arm64", "linux-x64"]   # only with platform-specific wheels
# wheels = ["./wheels/somepkg-1.0-py3-none-any.whl"]

# Declare only what you use; each needs a short reason.
# [permissions]
# files = "Import/export files"
# network = "Download assets"

[build]
paths_exclude_pattern = ["__pycache__/", "/.git/", "/tests/", "*.zip"]
"#;

const INIT: &str = r#""""__NAME__ - Blender extension template (4.2+ extension format, verified on 5.3)."""
import bpy

from . import operators, ui

classes = (
    operators.__PREFIX___PG_settings,
    operators.__PREFIX___OT_offset_selected,
    ui.__PREFIX___PT_main,
    ui.__PREFIX___AP_preferences,
)


def register():
    for c in classes:
        bpy.utils.register_class(c)
    bpy.types.Scene.__ID__ = bpy.props.PointerProperty(type=operators.__PREFIX___PG_settings)
    bpy.types.VIEW3D_MT_object.append(ui.menu_func)


def unregister():
    bpy.types.VIEW3D_MT_object.remove(ui.menu_func)
    del bpy.types.Scene.__ID__
    for c in reversed(classes):
        bpy.utils.unregister_class(c)
"#;

const OPERATORS: &str = r#"import bpy
from bpy.props import EnumProperty, FloatProperty


class __PREFIX___PG_settings(bpy.types.PropertyGroup):
    distance: FloatProperty(name="Distance", default=0.1, min=0.0, soft_max=10.0, unit="LENGTH")
    axis: EnumProperty(name="Axis", items=(("X", "X", ""), ("Y", "Y", ""), ("Z", "Z", "")), default="Z")


class __PREFIX___OT_offset_selected(bpy.types.Operator):
    """Move selected objects along an axis"""  # tooltip
    bl_idname = "__ID__.offset_selected"
    bl_label = "Offset Selected"
    bl_options = {"REGISTER", "UNDO"}  # UNDO: one undo step; REGISTER: redo panel

    distance: FloatProperty(name="Distance", default=0.1, unit="LENGTH")
    axis: EnumProperty(name="Axis", items=(("X", "X", ""), ("Y", "Y", ""), ("Z", "Z", "")), default="Z")

    @classmethod
    def poll(cls, context):
        return context.mode == "OBJECT" and bool(context.selected_objects)

    def invoke(self, context, event):
        s = context.scene.__ID__  # start from the panel settings
        self.distance, self.axis = s.distance, s.axis
        return self.execute(context)

    def execute(self, context):
        i = "XYZ".index(self.axis)
        for ob in context.selected_objects:
            ob.location[i] += self.distance
        self.report({"INFO"}, f"Moved {len(context.selected_objects)} objects")
        return {"FINISHED"}
"#;

const UI: &str = r#"import bpy


class __PREFIX___PT_main(bpy.types.Panel):
    bl_label = "__NAME__"
    bl_idname = "__PREFIX___PT_main"
    bl_space_type = "VIEW_3D"
    bl_region_type = "UI"
    bl_category = "__NAME__"  # sidebar (N) tab

    def draw(self, context):
        s = context.scene.__ID__
        col = self.layout.column(align=True)
        col.use_property_split = True
        col.prop(s, "distance")
        col.prop(s, "axis")
        self.layout.operator("__ID__.offset_selected", icon="ORIENTATION_GLOBAL")


class __PREFIX___AP_preferences(bpy.types.AddonPreferences):
    bl_idname = __package__  # extensions: package name, never a hard-coded string

    verbose: bpy.props.BoolProperty(name="Verbose reports", default=False)

    def draw(self, context):
        self.layout.prop(self, "verbose")


def menu_func(self, context):
    self.layout.operator("__ID__.offset_selected")
"#;

/// Checks the extension id against the manifest rules (lowercase letters, digits, underscores).
pub fn validate_id(id: &str) -> Result<()> {
    let mut chars = id.chars();
    let starts_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    if !starts_ok
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        bail!("extension id {id:?} must start with a lowercase letter and use only a-z, 0-9, _");
    }
    Ok(())
}

/// Checks the display name: 1-64 characters of a-z, A-Z, 0-9, space and `_-.()`, starting with a
/// letter or digit. Quotes, backslashes, control characters and newlines are rejected outright.
pub fn validate_name(name: &str) -> Result<()> {
    let ok_char = |c: char| c.is_ascii_alphanumeric() || " _-.()".contains(c);
    let starts_ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    if name.len() > 64 || !starts_ok || !name.chars().all(ok_char) {
        bail!(
            "display name {name:?} must be 1-64 characters of a-z, A-Z, 0-9, space, _ - . ( ) and start with a letter or digit"
        );
    }
    Ok(())
}

/// Escapes a string for a TOML basic string or a Python double-quoted literal: backslash, quote
/// and control characters (as `\uXXXX`, valid in both languages).
pub fn escape_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Class-name prefix: the id without underscores, uppercased (`my_tool` -> `MYTOOL`).
pub fn class_prefix(id: &str) -> String {
    id.replace('_', "").to_ascii_uppercase()
}

/// Renders `(relative path, contents)` for the package. The name is validated first, then escaped
/// for each literal context (the manifest is TOML, the modules are Python).
pub fn render(args: &AddonArgs) -> Result<Vec<(&'static str, String)>> {
    validate_id(&args.id)?;
    validate_name(&args.name)?;
    let id = &args.id;
    let prefix = class_prefix(id);
    let name = escape_string_literal(&args.name);
    let fill = |src: &str| {
        src.replace("__ID__", id)
            .replace("__PREFIX__", &prefix)
            .replace("__NAME__", &name)
    };
    Ok(vec![
        ("blender_manifest.toml", fill(MANIFEST)),
        ("__init__.py", fill(INIT)),
        ("operators.py", fill(OPERATORS)),
        ("ui.py", fill(UI)),
    ])
}

/// Writes the package under `args.dest` and reports the files written.
pub fn run(args: &AddonArgs) -> Result<Value> {
    let files = render(args)?;
    fs::create_dir_all(&args.dest)?;
    let mut written = Vec::new();
    for (rel, body) in &files {
        let path: &Path = &args.dest.join(rel);
        fs::write(path, body)?;
        written.push(path.display().to_string());
    }
    Ok(json!({"ok": true, "id": args.id, "written": written}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(id: &str) -> AddonArgs {
        AddonArgs {
            id: id.into(),
            name: "My Tool".into(),
            dest: PathBuf::from("unused"),
        }
    }

    #[test]
    fn rejects_ids_the_manifest_forbids() {
        assert!(validate_id("My-Tool").is_err());
        assert!(validate_id("_tool").is_err());
        assert!(validate_id("tool2_ok").is_ok());
    }

    #[test]
    fn manifest_and_classes_follow_the_id() {
        let files = render(&args("paint_bucket")).unwrap_or_default();
        let get = |name: &str| {
            files
                .iter()
                .find(|(p, _)| *p == name)
                .map(|(_, b)| b.clone())
                .unwrap_or_default()
        };
        assert!(get("blender_manifest.toml").contains("id = \"paint_bucket\""));
        assert!(get("operators.py").contains("class PAINTBUCKET_OT_offset_selected"));
        assert!(get("operators.py").contains("bl_idname = \"paint_bucket.offset_selected\""));
        assert!(get("__init__.py").contains("bpy.types.Scene.paint_bucket = "));
        assert!(!get("ui.py").contains("__ID__") && !get("ui.py").contains("__PREFIX__"));
    }

    #[test]
    fn rejects_names_that_could_break_generated_code() {
        for bad in [
            "a\"b",
            "a\\b",
            "a\nb",
            "a\"\"\"b",
            "'x'",
            "x;import os",
            "",
            " lead",
            "tab\tx",
        ] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn accepts_plain_display_names_and_writes_them_verbatim() {
        let mut a = args("paint_bucket");
        a.name = "My Tool (v2).x".into();
        let files = render(&a).unwrap_or_default();
        assert!(
            files
                .iter()
                .any(|(p, b)| *p == "blender_manifest.toml"
                    && b.contains("name = \"My Tool (v2).x\""))
        );
    }

    #[test]
    fn escapes_quotes_backslashes_and_controls() {
        assert_eq!(escape_string_literal("a\"b\\c"), "a\\\"b\\\\c");
        assert_eq!(escape_string_literal("a\nb"), "a\\u000Ab");
    }

    #[test]
    fn render_refuses_injected_names() {
        let mut a = args("paint_bucket");
        a.name = "x\"\"\"\nimport os".into();
        assert!(render(&a).is_err());
    }
}
