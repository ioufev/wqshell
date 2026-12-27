mod install;
pub(crate) mod ui;
use anyhow::{Context, Result, ensure};
pub use install::{acknowledge, handle_helper};
use ring::signature::{ED25519, UnparsedPublicKey};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};
pub use ui::init;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const KEY: &[u8; 32] = include_bytes!("../../assets/update.pub");
const RELEASES: &str = "https://github.com/ioufev/wqshell/releases";
const LIMIT: u64 = 512 * 1024 * 1024;
fn platform() -> &'static str {
    if cfg!(all(windows, target_arch = "x86_64")) {
        "windows-x64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "macos-x86_64"
    } else {
        "unsupported"
    }
}
fn root() -> PathBuf {
    dirs::data_dir().expect("data directory").join("wqshell")
}
fn agent(seconds: u64) -> Result<ureq::Agent> {
    Ok(crate::sync::proxy::Settings::load(&root().join("sync"))?
        .http()?
        .timeout_per_read(Some(Duration::from_secs(12)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(seconds)))
        .build()
        .into())
}
fn get(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    agent
        .get(url)
        .header("User-Agent", "WqShell-Updater")
        .call()?
        .body_mut()
        .as_reader()
        .take(2097153)
        .read_to_end(&mut b)?;
    ensure!(b.len() <= 2097152, "Oversized response");
    Ok(b)
}
#[derive(Deserialize, Clone)]
struct Asset {
    size: u64,
    sha256: String,
}
#[derive(Deserialize)]
struct Manifest {
    version: String,
    notes: std::collections::HashMap<String, String>,
    platforms: std::collections::HashMap<String, Asset>,
}
#[derive(Clone)]
struct Release {
    version: String,
    zh: String,
    en: String,
    asset: Asset,
    raw: Vec<u8>,
    sig: Vec<u8>,
}
fn verify(raw: Vec<u8>, sig: Vec<u8>, key: &[u8]) -> Result<Release> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&raw, &sig)
        .map_err(|_| anyhow::anyhow!("Invalid update signature"))?;
    let mut m: Manifest = serde_json::from_slice(&raw)?;
    ensure!(
        Version::parse(&m.version)?
            .cmp_precedence(&Version::parse(VERSION)?)
            .is_gt(),
        "Not a newer version"
    );
    let asset = m
        .platforms
        .remove(platform())
        .context("Unsupported platform")?;
    ensure!((1..=LIMIT).contains(&asset.size));
    Ok(Release {
        version: m.version,
        asset,
        zh: m.notes.remove("zh-CN").context("Missing Chinese notes")?,
        en: m.notes.remove("en").context("Missing English notes")?,
        raw,
        sig,
    })
}
#[derive(Deserialize)]
struct Tag {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}
fn check(beta: bool) -> Result<Option<Release>> {
    let a = agent(30)?;
    let tags: Vec<Tag> = serde_json::from_slice(&get(
        &a,
        "https://api.github.com/repos/ioufev/wqshell/releases?per_page=30",
    )?)?;
    let current = Version::parse(VERSION)?;
    let Some(v) = tags
        .iter()
        .filter(|t| !t.draft && (beta || !t.prerelease))
        .filter_map(|t| Version::parse(t.tag_name.strip_prefix('v')?).ok())
        .filter(|v| (beta || v.pre.is_empty()) && v.cmp_precedence(&current).is_gt())
        .max()
    else {
        return Ok(None);
    };
    let url = format!("{RELEASES}/download/v{v}/latest.json");
    let r = verify(get(&a, &url)?, get(&a, &format!("{url}.sig"))?, KEY)?;
    ensure!(v.to_string() == r.version, "Version mismatch");
    Ok(Some(r))
}
#[derive(Default)]
struct Progress {
    bytes: AtomicU64,
    cancel: AtomicBool,
}
fn stream(mut input: impl Read, mut out: impl Write, asset: &Asset, p: &Progress) -> Result<()> {
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buf = [0; 65536];
    loop {
        ensure!(!p.cancel.load(Ordering::Relaxed), "Cancelled");
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        ensure!(size <= asset.size, "Invalid size");
        hash.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        p.bytes.store(size, Ordering::Relaxed);
    }
    ensure!(
        size == asset.size && hex_digest(hash) == asset.sha256,
        "Invalid package checksum"
    );
    Ok(())
}
fn download(r: &Release, p: &Progress) -> Result<tempfile::TempDir> {
    let dir = install::stage()?;
    let url = format!(
        "{RELEASES}/download/v{}/wqshell-{}.zip",
        r.version,
        platform()
    );
    let mut res = agent(900)?.get(&url).call()?;
    ensure!(!p.cancel.load(Ordering::Relaxed), "Cancelled");
    let mut f = std::fs::File::create(dir.path().join("update.zip"))?;
    stream(res.body_mut().as_reader(), &mut f, &r.asset, p)?;
    f.sync_all()?;
    std::fs::write(dir.path().join("latest.json"), &r.raw)?;
    std::fs::write(dir.path().join("latest.json.sig"), &r.sig)?;
    Ok(dir)
}
fn hex_digest(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
