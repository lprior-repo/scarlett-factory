use super::{Checkout, FsError, Value};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use regex::{Regex, RegexBuilder};
use scarlett_runtime::session_runtime::workspace_fs::{Entry, EntryKind};
use std::fmt::Write as _;

#[path = "agent-workspace-structural.rs"]
mod structural;

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_MATCHES: usize = 1000;
const MAX_ENTRIES: usize = 4096;

pub(super) struct Query {
    root: String,
    hidden: bool,
    ignore: bool,
    pattern: GlobSet,
    action: Action,
}
enum Action {
    Tree {
        depth: usize,
        dirs_only: bool,
        exclude: Vec<String>,
        extension: Option<String>,
    },
    Grep {
        regex: Regex,
        context: usize,
        per_file: usize,
        structural: Option<String>,
        symbol: Option<String>,
    },
}

fn globs<'a>(patterns: impl Iterator<Item = &'a str>) -> Result<GlobSet, &'static str> {
    let mut builder = GlobSetBuilder::new();
    for (i, p) in patterns.filter(|p| !p.trim().is_empty()).enumerate() {
        if p.len() > 2048 || i >= 64 {
            return Err("Too many or oversized patterns");
        }
        builder.add(
            GlobBuilder::new(p)
                .literal_separator(true)
                .build()
                .map_err(|_| "Invalid glob pattern")?,
        );
    }
    builder.build().map_err(|_| "Invalid glob pattern")
}

pub(super) fn parse(tool: &str, data: &Value) -> Result<Query, &'static str> {
    let args = data.as_object().ok_or("Expected a tool argument object")?;
    let flag = |key: &str, default| {
        args.get(key).map_or(Ok(default), |v| {
            v.as_bool().ok_or("Expected boolean option")
        })
    };
    let number = |key: &str, default| {
        args.get(key).map_or(Ok(default), |v| {
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("Expected non-negative integer")
        })
    };
    let text = |key: &str| {
        args.get(key)
            .map(|v| v.as_str().ok_or("Expected text option"))
            .transpose()
    };
    let path = text("path")?.unwrap_or(".");
    if path.len() > 2048 || path.split('/').any(|part| part == "..") {
        return Err("Invalid workspace path");
    }
    if tool == "find_files" {
        let pattern = match args.get("pattern") {
            Some(Value::Array(values))
                if values.len() <= 64 && values.iter().all(Value::is_string) =>
            {
                globs(values.iter().filter_map(Value::as_str))?
            }
            _ => globs(text("pattern")?.into_iter())?,
        };
        return Ok(Query {
            root: path.to_owned(),
            hidden: flag("showHidden", false)?,
            ignore: flag("respectGitignore", true)?,
            pattern,
            action: Action::Tree {
                depth: number("maxDepth", 2)?.min(32),
                dirs_only: flag("dirsOnly", false)?,
                exclude: text("exclude")?
                    .unwrap_or_default()
                    .split('|')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect(),
                extension: text("extension")?
                    .filter(|s| !s.is_empty())
                    .map(|ext| format!(".{}", ext.trim_start_matches('.'))),
            },
        });
    }
    let raw = text("pattern")?.ok_or("Pattern is required")?;
    if raw.chars().count() > 1000 {
        return Err("Pattern is too long");
    }
    let structural = flag("structural", false)?;
    let symbol = flag("symbol", false)?;
    if structural && symbol {
        return Err("Choose one search mode");
    }
    if symbol && syn::parse_str::<syn::Ident>(raw).is_err() {
        return Err("Symbol must be a Rust identifier");
    }
    if structural && syn::parse_str::<syn::Item>(raw).is_err() {
        return Err("Structural pattern must be a Rust item");
    }
    let literal = flag("literal", false)?;
    let escaped;
    let expression = if literal || structural || symbol {
        escaped = regex::escape(raw);
        escaped.as_str()
    } else {
        raw
    };
    let regex = RegexBuilder::new(expression)
        .case_insensitive(!flag("caseSensitive", true)?)
        .build()
        .map_err(|_| "Invalid regular expression")?;
    let path = path.strip_prefix("./").unwrap_or(path);
    let (root, pattern) = if let Some(index) = path.find(['*', '?', '[', '{']) {
        let prefix = path[..index].rfind('/').map_or(0, |n| n + 1);
        (
            if prefix == 0 { "." } else { &path[..prefix] },
            globs(std::iter::once(&path[prefix..]))?,
        )
    } else {
        (path, GlobSet::empty())
    };
    let per_file = number("maxCount", MAX_MATCHES)?.min(MAX_MATCHES);
    if per_file == 0 {
        return Err("maxCount must be positive");
    }
    Ok(Query {
        root: root.to_owned(),
        hidden: flag("includeHidden", false)?,
        ignore: true,
        pattern,
        action: Action::Grep {
            regex,
            context: number("contextLines", 0)?.min(500),
            per_file,
            structural: structural.then(|| raw.to_owned()),
            symbol: symbol.then(|| raw.to_owned()),
        },
    })
}

pub(super) fn decision_queries(data: &Value) -> Result<Vec<(&'static str, Query)>, &'static str> {
    let args = data.as_object().ok_or("Expected a tool argument object")?;
    let mut queries = Vec::new();
    let mut literal = args.clone();
    literal.insert("literal".into(), Value::Bool(true));
    literal.remove("structural");
    literal.remove("symbol");
    queries.push(("literal", parse("search_content", &Value::Object(literal))?));
    for (field, mode) in [("structuralPattern", "structural"), ("symbolName", "symbol")] {
        if let Some(pattern) = args.get(field) {
            let mut options = args.clone();
            options.insert("pattern".into(), pattern.clone());
            options.remove("structural");
            options.remove("symbol");
            options.insert(mode.into(), Value::Bool(true));
            queries.push((mode, parse("search_content", &Value::Object(options))?));
        }
    }
    Ok(queries)
}

fn is_text_file(path: &str) -> bool {
    let Some(ext) = std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
    else {
        return false;
    };
    const TEXT: &[&str] = &[
        "md",
        "txt",
        "json",
        "yaml",
        "yml",
        "js",
        "mjs",
        "ts",
        "tsx",
        "jsx",
        "py",
        "rb",
        "go",
        "rs",
        "java",
        "c",
        "cpp",
        "h",
        "hpp",
        "sh",
        "bash",
        "zsh",
        "html",
        "htm",
        "css",
        "xml",
        "toml",
        "ini",
        "env",
        "csv",
        "sql",
        "graphql",
        "gql",
        "vue",
        "svg",
        "mdx",
        "scss",
        "sass",
        "less",
        "svelte",
        "php",
        "swift",
        "kt",
        "kts",
        "dart",
        "lua",
        "r",
        "tf",
        "tfvars",
        "sas",
        "log",
        "jsonl",
        "erb",
        "hbs",
        "handlebars",
        "haml",
        "slim",
        "ejs",
        "mustache",
        "jinja",
        "j2",
        "twig",
        "cshtml",
        "gemspec",
        "lock",
        "proto",
        "gradle",
        "properties",
    ];
    TEXT.iter().any(|known| ext.eq_ignore_ascii_case(known))
}

struct Walk<'a> {
    checkout: &'a Checkout,
    query: &'a Query,
    filters: Vec<(usize, Gitignore)>,
    ignore: bool,
    budget: usize,
    entries: usize,
    output: String,
    dirs: usize,
    files: usize,
    matches: usize,
    truncated: bool,
}

pub(super) fn run(checkout: &Checkout, query: Query) -> Result<String, FsError> {
    let root = checkout.resolve_path(&query.root)?;
    let path = root.absolute();
    let base = path.trim_start_matches('/');
    let mut walk = Walk {
        ignore: query.ignore && !base.split('/').any(|part| part == "node_modules"),
        checkout,
        query: &query,
        filters: Vec::new(),
        budget: MAX_BYTES,
        entries: MAX_ENTRIES,
        output: String::new(),
        dirs: 0,
        files: 0,
        matches: 0,
        truncated: false,
    };
    if matches!(query.action, Action::Tree { .. }) {
        walk.output.push('.');
    }
    if matches!(query.action, Action::Grep { .. }) && checkout.stat(&root)?.kind == EntryKind::File
    {
        if !is_text_file(base) {
            return Ok(
                "0 matches across 0 files (1 file skipped: unsupported extension)\n---".into(),
            );
        }
        walk.grep(base)?;
    } else {
        walk.load_ancestors(base)?;
        walk.directory(base, "", 0)?;
    }
    Ok(walk.finish())
}

fn joined(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.to_owned()
    } else {
        format!("{base}/{name}")
    }
}

impl Walk<'_> {
    fn load_ignore(&mut self, base: &str) -> Result<(), FsError> {
        let path = self.checkout.resolve_path(&joined(base, ".gitignore"))?;
        let bytes = match self.checkout.read_bounded(&path, self.budget.min(65536)) {
            Ok(bytes) => bytes,
            Err(FsError::System(rustix::io::Errno::NOENT)) => return Ok(()),
            Err(error) => return Err(error),
        };
        self.budget -= bytes.len();
        let mut builder = GitignoreBuilder::new("");
        for line in String::from_utf8_lossy(&bytes).lines() {
            builder.add_line(None, line).map_err(|_| FsError::Unsafe)?;
        }
        let start = if base.is_empty() { 0 } else { base.len() + 1 };
        self.filters
            .push((start, builder.build().map_err(|_| FsError::Limit)?));
        Ok(())
    }

    fn load_ancestors(&mut self, base: &str) -> Result<(), FsError> {
        if !self.ignore || base.is_empty() {
            return Ok(());
        }
        let mut parent = "";
        for (depth, end) in base
            .match_indices('/')
            .map(|(i, _)| i)
            .chain([base.len()])
            .enumerate()
        {
            if depth >= 32 {
                return Err(FsError::Limit);
            }
            self.load_ignore(parent)?;
            parent = &base[..end];
            if self.ignored(parent, true) {
                self.ignore = false;
                self.filters.clear();
                break;
            }
        }
        Ok(())
    }

    fn ignored(&self, path: &str, dir: bool) -> bool {
        for (start, filter) in self.filters.iter().rev() {
            let decision = filter.matched(&path[*start..], dir);
            if !decision.is_none() {
                return decision.is_ignore();
            }
        }
        false
    }

    fn directory(&mut self, base: &str, relative: &str, level: usize) -> Result<(), FsError> {
        if let Action::Tree { depth, .. } = &self.query.action
            && level >= *depth
        {
            self.truncated = true;
            return Ok(());
        }
        if level >= 32 {
            return Err(FsError::Limit);
        }
        let root = self
            .checkout
            .resolve_path(if base.is_empty() { "." } else { base })?;
        let mut entries = self.checkout.list(&root, false)?;
        self.entries = self
            .entries
            .checked_sub(entries.len())
            .ok_or(FsError::Limit)?;
        let prev = self.filters.len();
        if self.ignore
            && entries
                .iter()
                .any(|e| e.name == ".gitignore" && e.kind == EntryKind::File)
        {
            self.load_ignore(base)?;
        }
        if matches!(self.query.action, Action::Tree { .. }) {
            entries.sort_by_key(|entry| entry.kind == EntryKind::File);
        }
        for entry in entries {
            if self.matches >= MAX_MATCHES {
                self.truncated = true;
                break;
            }
            let rel = joined(relative, &entry.name);
            let path = joined(base, &entry.name);
            if !self.include(&entry, &rel, &path) {
                continue;
            }
            if matches!(self.query.action, Action::Tree { .. }) {
                self.output.push('\n');
                for _ in 0..level {
                    self.output.push('\t');
                }
                self.output.push_str(&entry.name);
            }
            if entry.kind == EntryKind::Directory {
                self.dirs += 1;
                self.directory(&path, &rel, level + 1)?;
            } else if matches!(self.query.action, Action::Tree { .. }) {
                self.files += 1;
            } else if is_text_file(&path) {
                self.grep(&path)?;
            }
        }
        self.filters.truncate(prev);
        Ok(())
    }

    fn include(&self, entry: &Entry, rel: &str, path: &str) -> bool {
        let dir = entry.kind == EntryKind::Directory;
        if !self.query.hidden && entry.name.starts_with('.') {
            return false;
        }
        if dir && (entry.name == ".git" || (self.ignore && entry.name == "node_modules")) {
            return false;
        }
        if let Action::Tree {
            dirs_only,
            exclude,
            extension,
            ..
        } = &self.query.action
        {
            if exclude.iter().any(|s| entry.name.contains(s)) {
                return false;
            }
            if !dir && (*dirs_only || extension.as_ref().is_some_and(|s| !entry.name.ends_with(s)))
            {
                return false;
            }
        }
        if !dir && !self.query.pattern.is_empty() && !self.query.pattern.is_match(rel) {
            return false;
        }
        !self.ignored(path, dir)
    }

    fn grep(&mut self, path: &str) -> Result<(), FsError> {
        let Action::Grep {
            regex,
            context,
            per_file,
            structural,
            symbol,
        } = &self.query.action
        else {
            return Err(FsError::Unsafe);
        };
        let file = self.checkout.resolve_path(path)?;
        let bytes = self.checkout.read_bounded(&file, self.budget)?;
        self.budget -= bytes.len();
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(());
        };
        if text.contains('\0') {
            return Ok(());
        }
        if let Some(pattern) = structural.as_ref().or(symbol.as_ref()) {
            let found = if structural.is_some() {
                structural::matches(text, pattern)
            } else {
                structural::symbol(text, pattern)
            };
            if path.ends_with(".rs") && found {
                self.files += 1;
                self.matches += 1;
                let _ = write!(self.output, "\n{path}: {pattern}");
            }
            return Ok(());
        }
        let limit = (*per_file).min(MAX_MATCHES - self.matches);
        let hits = text
            .lines()
            .enumerate()
            .filter_map(|(n, line)| {
                regex
                    .find(line)
                    .map(|m| (n, line[..m.start()].encode_utf16().count() + 1))
            })
            .take(limit)
            .collect::<Vec<_>>();
        if hits.is_empty() {
            return Ok(());
        }
        self.files += 1;
        self.matches += hits.len();
        let mut cursor = 0;
        let mut last = None;
        for (i, line) in text.lines().enumerate() {
            while cursor < hits.len() && hits[cursor].0 + context < i {
                cursor += 1;
            }
            if cursor == hits.len() {
                break;
            }
            if i + context < hits[cursor].0 {
                continue;
            }
            if *context > 0 && last.is_some_and(|n: usize| n + 1 < i) {
                self.output.push_str("\n--");
            }
            last = Some(i);
            match hits.binary_search_by_key(&i, |h| h.0) {
                Ok(index) => {
                    let _ = write!(self.output, "\n{path}:{}:{}: ", i + 1, hits[index].1);
                    if let Some((end, _)) = line.char_indices().nth(500) {
                        self.output.push_str(&line[..end]);
                        self.output.push_str("...");
                    } else {
                        self.output.push_str(line);
                    }
                }
                Err(_) => {
                    let _ = write!(self.output, "\n{path}:{}- {line}", i + 1);
                }
            }
            if self.output.len() > MAX_BYTES {
                return Err(FsError::Limit);
            }
        }
        Ok(())
    }

    fn finish(mut self) -> String {
        let files = if self.files == 1 { "file" } else { "files" };
        match self.query.action {
            Action::Tree { depth, .. } => {
                let dirs = if self.dirs == 1 {
                    "directory"
                } else {
                    "directories"
                };
                let _ = write!(
                    self.output,
                    "\n\n{} {dirs}, {} {files}",
                    self.dirs, self.files
                );
                if self.truncated {
                    let _ = write!(self.output, " (truncated at depth {depth})");
                }
                self.output
            }
            Action::Grep { .. } => {
                let hits = if self.matches == 1 {
                    "match"
                } else {
                    "matches"
                };
                let suffix = if self.truncated || self.matches == MAX_MATCHES {
                    " (truncated at 1000)"
                } else {
                    ""
                };
                format!(
                    "{} {hits} across {} {files}{suffix}\n---{}",
                    self.matches, self.files, self.output
                )
            }
        }
    }
}
