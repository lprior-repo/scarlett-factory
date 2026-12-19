use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::Command;

fn die(msg: &str) -> i32 {
    eprintln!("check-source-languages: {msg}");
    2
}

fn usage() -> &'static str {
    "usage: check-source-languages [REPO_ROOT]"
}

pub fn name_language(lbase: &str) -> Option<&'static str> {
    let rest_initial = lbase.strip_prefix('.').unwrap_or(lbase);
    let stem = rest_initial.split('.').next().unwrap_or("");
    if matches!(
        stem,
        "rakefile" | "gemfile" | "guardfile" | "vagrantfile" | "podfile" | "brewfile"
    ) {
        return Some("ruby");
    }
    let mut rest = rest_initial;
    if !lbase.starts_with('.') {
        let (_, after) = rest.split_once('.')?;
        rest = after;
    }
    while !rest.is_empty() {
        let (part, next_rest) = match rest.split_once('.') {
            Some((p, r)) => (p, r),
            None => (rest, ""),
        };
        rest = next_rest;
        match part {
            "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts" | "ts" | "tsx" | "mdx" => {
                return Some("javascript-typescript");
            }
            "py" | "pyi" | "pyw" | "pyc" | "pyo" | "ipynb" => {
                return Some("python");
            }
            "rb" | "rake" | "gemspec" | "erb" => {
                return Some("ruby");
            }
            "sql" => {
                return Some("sql");
            }
            "zsh" | "fish" | "ksh" | "csh" | "tcsh" | "nu" | "ps1" | "bat" | "cmd" => {
                return Some("non-bash-shell");
            }
            "pl" | "pm" | "php" | "lua" | "coffee" | "vue" | "svelte" => {
                return Some("other-scripting");
            }
            _ => {}
        }
    }
    None
}

pub fn bash_quote(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "''".to_owned();
    }
    let needs_ansi = bytes.iter().any(|&b| !(0x20..0x7f).contains(&b));
    if needs_ansi {
        let mut out = String::from("$'");
        for &b in bytes {
            match b {
                b'\'' => out.push_str("\\'"),
                b'\\' => out.push_str("\\\\"),
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                0x07 => out.push_str("\\a"),
                0x08 => out.push_str("\\b"),
                0x0c => out.push_str("\\f"),
                0x0b => out.push_str("\\v"),
                0x1b => out.push_str("\\E"),
                0x20..=0x7e => out.push(b as char),
                other => out.push_str(&format!("\\{other:03o}")),
            }
        }
        out.push('\'');
        return out;
    }
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        let safe = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'/' | b'.' | b'_' | b'-' | b'+' | b':' | b'@' | b',' | b'%'
            );
        if !safe && b < 0x80 {
            out.push('\\');
        }
        out.push(b as char);
    }
    out
}

fn check_shebang(first_line: &[u8]) -> Option<Result<(), String>> {
    let stripped_bom = first_line
        .strip_prefix(&[0xef, 0xbb, 0xbf])
        .unwrap_or(first_line);
    let trimmed_cr = stripped_bom.strip_suffix(b"\r").unwrap_or(stripped_bom);
    if !trimmed_cr.starts_with(b"#!") || trimmed_cr.starts_with(b"#![") {
        return None;
    }
    let rest = &trimmed_cr[2..];
    let rest_str = String::from_utf8_lossy(rest);
    let toks: Vec<&str> = rest_str.split_ascii_whitespace().collect();
    if toks.is_empty() {
        return Some(Err("unparseable-shebang".to_owned()));
    }
    let mut interp = toks[0].rsplit('/').next().unwrap_or("");
    if interp == "env" {
        interp = "";
        for t in &toks[1..] {
            if t.starts_with('-') || t.contains('=') {
                continue;
            }
            interp = t.rsplit('/').next().unwrap_or("");
            break;
        }
    }
    match interp {
        "" => Some(Err("unparseable-shebang".to_owned())),
        "bash" | "cargo" | "rust-script" => Some(Ok(())),
        other => Some(Err(format!("non-bash-shebang:{other}"))),
    }
}

fn read_first_line(file: &mut File) -> io::Result<Vec<u8>> {
    let mut buf = [0u8; 512];
    let mut total = 0usize;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(pos) = buf[total..total + n].iter().position(|&b| b == b'\n') {
                    total += pos;
                    break;
                }
                total += n;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(buf[..total].to_vec())
}

fn has_embedded_script(bytes: &[u8]) -> bool {
    let lower: Vec<u8> = bytes.iter().map(|b| b.to_ascii_lowercase()).collect();
    if lower.windows(7).any(|w| w == b"<script") {
        return true;
    }
    if lower.windows(11).any(|w| w == b"javascript:") {
        return true;
    }
    let mut i = 0usize;
    while i < lower.len() {
        if lower[i].is_ascii_whitespace()
            && i + 3 < lower.len()
            && lower[i + 1] == b'o'
            && lower[i + 2] == b'n'
            && lower[i + 3].is_ascii_alphabetic()
        {
            let mut j = i + 4;
            while j < lower.len() && lower[j].is_ascii_alphabetic() {
                j += 1;
            }
            while j < lower.len() && lower[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < lower.len() && lower[j] == b'=' {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_allowed_extension(ext: &str) -> bool {
    matches!(
        ext,
        "rs" | "sh"
            | "bash"
            | "toml"
            | "lock"
            | "md"
            | "markdown"
            | "css"
            | "json"
            | "jsonl"
            | "yaml"
            | "yml"
            | "csv"
            | "tsv"
            | "txt"
            | "ini"
            | "xml"
            | "service"
            | "timer"
            | "socket"
            | "env"
            | "example"
            | "gitignore"
            | "gitattributes"
            | "dockerignore"
            | "editorconfig"
            | "gitkeep"
            | "sha256"
    )
}

fn is_allowed_basename(lbase: &str) -> bool {
    matches!(
        lbase,
        "license"
            | "licence"
            | "readme"
            | "notice"
            | "copying"
            | "changelog"
            | "authors"
            | "codeowners"
    )
}

fn resolve_git_root() -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

fn is_retired_node_factory_path(path: &[u8]) -> bool {
    if matches!(
        path,
        b"package.json"
            | b"package-lock.json"
            | b"npm-shrinkwrap.json"
            | b"pnpm-lock.yaml"
            | b"yarn.lock"
            | b"bun.lock"
            | b"bun.lockb"
            | b"src/mastra/index.ts"
    ) {
        return true;
    }
    path.strip_prefix(b"vendor/mastra-")
        .is_some_and(|name| !name.contains(&b'/') && name.ends_with(b".tgz"))
}

pub fn run_check_source_languages(args: &[String]) -> i32 {
    if let Some(first) = args.first()
        && (first == "-h" || first == "--help")
    {
        println!("{}", usage());
        return 0;
    }
    if args.len() > 1 {
        eprintln!("{}", usage());
        return 2;
    }
    let root_input = match args.first() {
        Some(p) => PathBuf::from(p),
        None => match resolve_git_root() {
            Some(r) => r,
            None => return die("not inside a git repository; pass REPO_ROOT"),
        },
    };
    let root = match fs::canonicalize(&root_input) {
        Ok(p) => p,
        Err(_) => return die(&format!("cannot enter {}", root_input.display())),
    };

    let ls_out = match Command::new("git")
        .arg("-C")
        .arg(&root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .output()
    {
        Ok(o) if o.status.success() => o.stdout,
        _ => return die(&format!("git ls-files failed in {}", root.display())),
    };

    let mut scanned = 0u64;
    let mut skipped_nontext = 0u64;
    let mut flagged: BTreeSet<String> = BTreeSet::new();

    for raw_rel in ls_out.split(|&b| b == 0) {
        if raw_rel.is_empty() {
            continue;
        }
        let (rel_bytes, isdir_flag) = match raw_rel.strip_suffix(b"/") {
            Some(stripped) => (stripped, true),
            None => (raw_rel, false),
        };
        if is_retired_node_factory_path(rel_bytes) {
            scanned += 1;
            flagged.insert(format!("retired-node-factory\t{}", bash_quote(rel_bytes)));
            continue;
        }
        let rel_os = OsStr::from_bytes(rel_bytes);
        let full_path = root.join(rel_os);

        let sym_meta = match fs::symlink_metadata(&full_path) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => {
                scanned += 1;
                flagged.insert(format!("unreadable\t{}", bash_quote(rel_bytes)));
                continue;
            }
        };
        scanned += 1;

        let is_symlink = sym_meta.file_type().is_symlink();
        let target_meta = fs::metadata(&full_path);

        if is_symlink && target_meta.is_err() {
            flagged.insert(format!("dangling-symlink\t{}", bash_quote(rel_bytes)));
            continue;
        }
        let meta = match target_meta {
            Ok(m) => m,
            Err(_) => {
                flagged.insert(format!("unreadable\t{}", bash_quote(rel_bytes)));
                continue;
            }
        };
        if isdir_flag || meta.is_dir() {
            flagged.insert(format!("unscanned-directory\t{}", bash_quote(rel_bytes)));
            continue;
        }
        if is_symlink {
            let resolved = match fs::canonicalize(&full_path) {
                Ok(p) => p,
                Err(_) => {
                    return die(&format!("cannot resolve symlink {}", bash_quote(rel_bytes)));
                }
            };
            if !resolved.starts_with(&root) || resolved == root {
                flagged.insert(format!("external-symlink\t{}", bash_quote(rel_bytes)));
                continue;
            }
        }
        if !meta.is_file() {
            flagged.insert(format!("not-regular-file\t{}", bash_quote(rel_bytes)));
            continue;
        }
        let mut file = match File::open(&full_path) {
            Ok(f) => f,
            Err(_) => {
                flagged.insert(format!("unreadable\t{}", bash_quote(rel_bytes)));
                continue;
            }
        };

        let rel_lossy = String::from_utf8_lossy(rel_bytes);
        let base = rel_lossy.rsplit('/').next().unwrap_or(&rel_lossy);
        let lbase = base.to_ascii_lowercase();
        if let Some(lang) = name_language(&lbase) {
            flagged.insert(format!(
                "disallowed-language:{lang}\t{}",
                bash_quote(rel_bytes)
            ));
            continue;
        }

        let first_line = read_first_line(&mut file).unwrap_or_default();
        if let Some(shebang_res) = check_shebang(&first_line) {
            match shebang_res {
                Ok(()) => continue,
                Err(reason) => {
                    flagged.insert(format!("{reason}\t{}", bash_quote(rel_bytes)));
                    continue;
                }
            }
        }

        let content = match fs::read(&full_path) {
            Ok(bytes) => bytes,
            Err(_) => {
                flagged.insert(format!("unreadable\t{}", bash_quote(rel_bytes)));
                continue;
            }
        };
        let is_binary = content.contains(&0);
        let has_non_newline = content.iter().any(|&b| b != b'\n');
        if is_binary || !has_non_newline {
            skipped_nontext += 1;
            continue;
        }

        if is_allowed_basename(&lbase) {
            continue;
        }
        let ext = match lbase.rsplit_once('.') {
            Some((_, e)) => e,
            None => "none",
        };
        if ext == "body" && rel_lossy.starts_with("rust/app-cases/http/") {
            continue;
        }
        if is_allowed_extension(ext) {
            continue;
        }
        if matches!(ext, "html" | "htm" | "svg") {
            if has_embedded_script(&content) {
                flagged.insert(format!("embedded-script\t{}", bash_quote(rel_bytes)));
            }
            continue;
        }
        flagged.insert(format!("unknown-text:{ext}\t{}", bash_quote(rel_bytes)));
    }

    for line in &flagged {
        println!("{line}");
    }
    let offenders = flagged.len();
    eprintln!(
        "check-source-languages: scanned={scanned} offenders={offenders} skipped_nontext={skipped_nontext}"
    );
    if offenders > 0 { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::is_retired_node_factory_path;

    #[test]
    fn rejects_retired_root_package_and_entry_point() {
        for path in [
            "package.json",
            "package-lock.json",
            "npm-shrinkwrap.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "bun.lock",
            "bun.lockb",
            "src/mastra/index.ts",
            "vendor/mastra-core-1.87.0-alpha.12.tgz",
            "vendor/mastra-factory-0.32.0-alpha.12.tgz",
        ] {
            assert!(is_retired_node_factory_path(path.as_bytes()), "{path}");
        }
    }

    #[test]
    fn preserves_new_workspace_crates_and_saved_evidence() {
        for path in [
            "crates/scarlett-core/Cargo.toml",
            "crates/scarlett-runtime/Cargo.toml",
            "crates/scarlett-server/Cargo.toml",
            "crates/scarlett-web/Cargo.toml",
            "rust/outcome/types/Cargo.toml",
            "rust/verified-factory/Cargo.toml",
            "rust/parity/archived-package.json",
            "rust/obligations-bindings.toml",
            "vendor/mastra-not-an-archive.txt",
            "vendor/mastra-evidence/nested.tgz",
        ] {
            assert!(!is_retired_node_factory_path(path.as_bytes()), "{path}");
        }
    }
}
