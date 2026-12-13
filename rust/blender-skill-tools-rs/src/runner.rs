use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

pub const MARK: &str = "@@JSON@@";

pub fn version_key(s: &str) -> (u32, u32) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let a = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i < b.len() && b[i] == b'.' {
            let c = i + 1;
            let mut j = c;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > c {
                let major = s[a..i].parse().unwrap_or(0);
                let minor = s[c..j].parse().unwrap_or(0);
                return (major, minor);
            }
        }
    }
    (0, 0)
}

pub fn find_blender_in(
    env_exe: Option<&str>,
    path_var: Option<&str>,
    roots: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(p) = env_exe.map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if let Some(hit) = path_var
        .into_iter()
        .flat_map(|v| std::env::split_paths(v))
        .map(|d| d.join("blender"))
        .find(|p| p.is_file())
    {
        return Some(hit);
    }
    let mut found: Vec<PathBuf> = Vec::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in rd.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("blender") {
                continue;
            }
            let exe = entry.path().join("blender");
            if exe.is_file() {
                found.push(exe);
            }
        }
    }
    found
        .into_iter()
        .max_by_key(|p| version_key(&p.to_string_lossy()))
}

pub fn default_roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/opt"), PathBuf::from("/usr/share")];
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(&home).join("blender"));
        roots.push(PathBuf::from(home));
    }
    roots
}

pub fn locate() -> Result<PathBuf> {
    let env_exe = std::env::var("BLENDER_EXE").ok();
    let path = std::env::var("PATH").ok();
    find_blender_in(env_exe.as_deref(), path.as_deref(), &default_roots())
        .ok_or_else(|| anyhow::anyhow!("Blender not found; set BLENDER_EXE"))
}

pub fn argv(blend: Option<&Path>, user_prefs: bool, program: &str) -> Vec<String> {
    let mut a = vec!["-b".to_string()];
    if let Some(b) = blend {
        a.push(b.display().to_string());
    }
    if !user_prefs {
        a.push("--factory-startup".into());
    }
    a.push("--python-exit-code".into());
    a.push("1".into());
    a.push("--python-expr".into());
    a.push(bootstrap(program));
    a
}

pub fn bootstrap(program: &str) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(program);
    format!("exec(__import__('base64').b64decode('{b64}').decode())")
}

pub fn marked_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter_map(|l| l.strip_prefix(MARK))
        .collect()
}

fn log_tail(stderr: &str, stdout: &str) -> String {
    let src = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let lines: Vec<&str> = src.trim().lines().collect();
    lines[lines.len().saturating_sub(15)..].join("\n")
}

pub static PRINT_PROGRAM: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
pub struct ProgramPrinted;

impl std::fmt::Display for ProgramPrinted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "program printed")
    }
}

impl std::error::Error for ProgramPrinted {}

pub fn run_program(
    exe: &Path,
    blend: Option<&Path>,
    user_prefs: bool,
    program: &str,
) -> Result<Value> {
    if PRINT_PROGRAM.load(Ordering::Relaxed) {
        println!("{program}");
        return Err(ProgramPrinted.into());
    }
    let out = Command::new(exe)
        .args(argv(blend, user_prefs, program))
        .output()
        .with_context(|| format!("launching {}", exe.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if let Some(last) = marked_lines(&stdout).last() {
        return serde_json::from_str(last).context("parsing Blender result JSON");
    }
    bail!(
        "Blender exited with {} and produced no result:\n{}",
        out.status,
        log_tail(&stderr, &stdout)
    )
}

pub fn run_expr(exe: &Path, blend: Option<&Path>, user_prefs: bool, code: &str) -> Result<String> {
    let mut a = vec!["-b".to_string()];
    if let Some(b) = blend {
        a.push(b.display().to_string());
    }
    if !user_prefs {
        a.push("--factory-startup".into());
    }
    a.extend([
        "--python-exit-code".into(),
        "1".into(),
        "--python-expr".into(),
        code.into(),
    ]);
    let out = Command::new(exe)
        .args(a)
        .output()
        .with_context(|| format!("launching {}", exe.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        bail!(
            "Blender exited with {}:\n{}",
            out.status,
            log_tail(&String::from_utf8_lossy(&out.stderr), &stdout)
        );
    }
    const NOISE: [&str; 5] = [
        "Blender ",
        "Read prefs",
        "Read blend",
        "Blender quit",
        "Color management",
    ];
    Ok(stdout
        .lines()
        .filter(|l| !l.is_empty() && !NOISE.iter().any(|n| l.starts_with(n)))
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_key_reads_first_major_minor() {
        assert_eq!(version_key("/opt/blender-4.2.1-linux/blender"), (4, 2));
        assert_eq!(version_key("/opt/blender-5.3/blender"), (5, 3));
        assert_eq!(version_key("/usr/bin/blender"), (0, 0));
    }

    #[test]
    fn env_override_beats_path_and_roots() {
        let exe = std::env::current_exe().ok();
        let env = exe.as_ref().map(|p| p.display().to_string());
        let found = find_blender_in(env.as_deref(), Some("/nonexistent"), &[]);
        assert_eq!(found, exe);
    }

    #[test]
    fn newest_install_wins_under_roots() {
        let root = std::env::temp_dir().join(format!("bt-roots-{}", std::process::id()));
        for name in ["blender-4.2", "blender-5.3", "blender-4.5"] {
            let d = root.join(name);
            std::fs::create_dir_all(&d).ok();
            std::fs::write(d.join("blender"), b"").ok();
        }
        let found = find_blender_in(None, None, std::slice::from_ref(&root));
        let _ = std::fs::remove_dir_all(&root);
        let found = found.map(|p| p.display().to_string()).unwrap_or_default();
        assert!(found.contains("blender-5.3"), "got {found}");
    }

    #[test]
    fn argv_runs_factory_startup_unless_user_prefs() {
        let a = argv(None, false, "print(1)");
        assert_eq!(a[0], "-b");
        assert!(a.contains(&"--factory-startup".to_string()));
        let b = argv(Some(Path::new("/tmp/x.blend")), true, "print(1)");
        assert!(!b.contains(&"--factory-startup".to_string()));
        assert!(b.contains(&"/tmp/x.blend".to_string()));
        assert_eq!(b.last().map(|s| s.starts_with("exec(")), Some(true));
    }

    #[test]
    fn bootstrap_round_trips_program() {
        use base64::Engine;
        let prog = "emit({'a': 1})\n";
        let boot = bootstrap(prog);
        let b64 = boot.split('\'').nth(3).unwrap_or_default();
        let back = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap_or_default();
        assert_eq!(String::from_utf8(back).unwrap_or_default(), prog);
    }

    #[test]
    fn marked_lines_ignore_banner_noise() {
        let out = "Blender 5.3\n@@JSON@@{\"ok\":true}\nBlender quit\n";
        assert_eq!(marked_lines(out), vec!["{\"ok\":true}"]);
    }
}
