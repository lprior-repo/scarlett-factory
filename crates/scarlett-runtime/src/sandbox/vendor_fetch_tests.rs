use std::collections::BTreeMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

type TestResult = std::result::Result<(), Box<dyn Error + Send + Sync>>;

/// Writes the path field itself, because the `tar` crate refuses to build the
/// hostile names some tests need.
fn archive(files: &[(&str, &str)]) -> io::Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, text) in files {
        let mut header = tar::Header::new_ustar();
        header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, text.as_bytes())?;
    }
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&builder.into_inner()?)?;
    gz.finish()
}

fn lock(packages: &[(&str, &str, &[u8])]) -> String {
    packages
        .iter()
        .map(|(name, version, archive)| {
            format!(
                "[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = \"{}\"\nchecksum = \"{:x}\"\n\n",
                CRATES_IO,
                Sha256::digest(archive)
            )
        })
        .collect()
}

type Requests = Arc<Mutex<Vec<String>>>;

async fn serve(files: BTreeMap<String, Vec<u8>>) -> io::Result<(String, Requests)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    let requests = Requests::default();
    let seen = Arc::clone(&requests);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = vec![0; 4096];
            let read = stream.read(&mut request).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
            let (status, body) = files
                .get(&path)
                .map_or(("404 Not Found", &[][..]), |body| ("200 OK", body));
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            if let Ok(mut seen) = seen.lock() {
                seen.push(path);
            }
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(body).await;
        }
    });
    Ok((address, requests))
}

fn names(vendor: &Path) -> io::Result<Vec<String>> {
    let mut names: Vec<_> = fs::read_dir(vendor)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<io::Result<_>>()?;
    names.sort();
    Ok(names)
}

#[tokio::test]
async fn only_missing_crates_are_downloaded_and_unpacked() -> TestResult {
    let vendor = tempfile::tempdir()?;
    fs::create_dir(vendor.path().join("present-1.0.0"))?;
    let added = archive(&[
        ("added-1.0.0+x.1/Cargo.toml", "[package]"),
        ("added-1.0.0+x.1/src/lib.rs", "pub fn f() {}"),
    ])?;
    let (address, requests) = serve(BTreeMap::from([(
        "/added/added-1.0.0%2Bx.1.crate".to_owned(),
        added.clone(),
    )]))
    .await?;
    let mut text = lock(&[("present", "1.0.0", b""), ("added", "1.0.0+x.1", &added)]);
    // A repeated entry is one download.
    text.push_str(&lock(&[("added", "1.0.0+x.1", &added)]));
    // Neither the project itself nor another registry's package is on crates.io.
    text.push_str("[[package]]\nname = \"own\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"other\"\nversion = \"1.0.0\"\nsource = \"registry+https://example.com/index\"\nchecksum = \"00\"\n");
    fetch(&text, vendor.path(), &address).await;

    let package = vendor.path().join("added-1.0.0+x.1");
    assert_eq!(
        fs::read_to_string(package.join("src/lib.rs"))?,
        "pub fn f() {}"
    );
    let checksum: serde_json::Value =
        serde_json::from_slice(&fs::read(package.join(".cargo-checksum.json"))?)?;
    assert_eq!(
        checksum["package"],
        format!("{:x}", Sha256::digest(&added)).as_str()
    );
    assert_eq!(names(vendor.path())?, ["added-1.0.0+x.1", "present-1.0.0"]);
    let requests = requests.lock().map_err(|_| "poisoned")?.clone();
    assert_eq!(requests, ["/added/added-1.0.0%2Bx.1.crate"]);
    Ok(())
}

#[tokio::test]
async fn a_crate_that_differs_from_the_lockfile_is_refused() -> TestResult {
    let vendor = tempfile::tempdir()?;
    let served = archive(&[("a-1.0.0/Cargo.toml", "[package]")])?;
    let good = archive(&[("b-1.0.0/Cargo.toml", "[package]")])?;
    let (address, _) = serve(BTreeMap::from([
        ("/a/a-1.0.0.crate".to_owned(), served),
        ("/b/b-1.0.0.crate".to_owned(), good.clone()),
    ]))
    .await?;
    let text = lock(&[
        ("a", "1.0.0", b"another archive"),
        ("gone", "1.0.0", b"never served"),
        ("b", "1.0.0", &good),
    ]);
    fetch(&text, vendor.path(), &address).await;
    // One bad crate must not stop the others, nor leave anything behind.
    assert_eq!(names(vendor.path())?, ["b-1.0.0"]);
    Ok(())
}

#[test]
fn an_archive_cannot_write_outside_its_package() -> TestResult {
    for path in [
        "a-1.0.0/../../escaped",
        "b-1.0.0/Cargo.toml",
        "/a-1.0.0/escaped",
        "a-1.0.0",
    ] {
        let parent = tempfile::tempdir()?;
        let vendor = parent.path().join("vendor");
        fs::create_dir(&vendor)?;
        let archive = archive(&[("a-1.0.0/Cargo.toml", "[package]"), (path, "x")])?;
        let package = Missing {
            name: "a".to_owned(),
            directory: "a-1.0.0".to_owned(),
            checksum: format!("{:x}", Sha256::digest(&archive)),
        };
        assert!(
            install(&archive, &vendor, &package, &AtomicU64::new(MAX_UNPACKED)).is_err(),
            "{path}"
        );
        assert_eq!(names(&vendor)?, Vec::<String>::new(), "{path}");
        assert_eq!(names(parent.path())?, ["vendor"], "{path}");
    }
    Ok(())
}

#[test]
fn a_stopped_or_exhausted_fetch_adds_nothing() -> TestResult {
    let files = [("a-1.0.0/Cargo.toml", "[package]"), ("a-1.0.0/b", "")];
    let archive = archive(&files)?;
    let package = Missing {
        name: "a".to_owned(),
        directory: "a-1.0.0".to_owned(),
        checksum: format!("{:x}", Sha256::digest(&archive)),
    };
    let vendor = tempfile::tempdir()?;
    let stopped = Budget(Arc::new(AtomicU64::new(MAX_UNPACKED)));
    let left = Arc::clone(&stopped.0);
    drop(stopped);
    // Two files and the final rename cost a block each.
    for budget in [&*left, &AtomicU64::new(BLOCK), &AtomicU64::new(2 * BLOCK)] {
        assert!(install(&archive, vendor.path(), &package, budget).is_err());
        assert_eq!(names(vendor.path())?, Vec::<String>::new());
    }
    install(
        &archive,
        vendor.path(),
        &package,
        &AtomicU64::new(3 * BLOCK),
    )?;
    assert_eq!(names(vendor.path())?, ["a-1.0.0"]);
    Ok(())
}
