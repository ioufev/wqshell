mod install;
mod status;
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

const VERSION: &str = env!("WQSHELL_VERSION");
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
fn get(agent: &ureq::Agent, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    agent
        .get(url)
        .header("User-Agent", "WqShell-Updater")
        .call()?
        .body_mut()
        .as_reader()
        .take(limit as u64 + 1)
        .read_to_end(&mut b)?;
    ensure!(b.len() <= limit, "Oversized response");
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
    source: Source,
    fallback: bool,
    version: String,
    zh: String,
    en: String,
    asset: Asset,
    raw: Vec<u8>,
    sig: Vec<u8>,
}
fn verify(raw: Vec<u8>, sig: Vec<u8>, key: &[u8]) -> Result<Release> {
    let m = verified_manifest(raw, sig, key)?;
    ensure!(
        Version::parse(&m.version)?
            .cmp_precedence(&Version::parse(VERSION)?)
            .is_gt(),
        "Not a newer version"
    );
    Ok(m)
}
fn verified_manifest(raw: Vec<u8>, sig: Vec<u8>, key: &[u8]) -> Result<Release> {
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&raw, &sig)
        .map_err(|_| anyhow::anyhow!("Invalid update signature"))?;
    let mut m: Manifest = serde_json::from_slice(&raw)?;
    let v = Version::parse(&m.version)?;
    ensure!(
        v.pre.is_empty() && v.build.is_empty(),
        "Expected stable release"
    );
    let asset = m
        .platforms
        .remove(platform())
        .context("Unsupported platform")?;
    ensure!((1..=LIMIT).contains(&asset.size));
    Ok(Release {
        source: Source::Github,
        fallback: false,
        version: m.version,
        asset,
        zh: m.notes.remove("zh-CN").context("Missing Chinese notes")?,
        en: m.notes.remove("en").context("Missing English notes")?,
        raw,
        sig,
    })
}
#[derive(Deserialize)]
struct Attachment {
    name: String,
    state: String,
    size: u64,
}

#[derive(Deserialize)]
struct Tag {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Attachment>,
}

const REQUIRED: [&str; 6] = [
    "latest.json",
    "latest.json.sig",
    "SHA256SUMS",
    "wqshell-macos-arm64.zip",
    "wqshell-macos-x86_64.zip",
    "wqshell-windows-x64.zip",
];

impl Tag {
    fn candidate(&self) -> Option<Version> {
        if self.draft || self.prerelease {
            return None;
        }
        let v = Version::parse(self.tag_name.strip_prefix('v')?).ok()?;
        if !v.build.is_empty() {
            return None;
        }
        if !v.pre.is_empty() {
            return None;
        }
        for name in REQUIRED {
            let file = self
                .assets
                .iter()
                .find(|a| a.name == name && a.state == "uploaded")?;
            let valid = match name {
                "latest.json.sig" => file.size == 64,
                "latest.json" | "SHA256SUMS" => (1..=2097152).contains(&file.size),
                _ => (1..=LIMIT).contains(&file.size),
            };
            if !valid {
                return None;
            }
        }
        Some(v)
    }
}

const CNB: &str = "https://cnb.cool/ioufev/wqshell/-/releases";

#[derive(Default, Debug, Copy, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
enum Source {
    #[default]
    Auto,
    Github,
    Cnb,
}
impl Source {
    fn order(self) -> &'static [Self] {
        match self {
            Self::Auto => &[Self::Github, Self::Cnb],
            Self::Github => &[Self::Github],
            Self::Cnb => &[Self::Cnb],
        }
    }
    fn url(self, version: &str, name: &str) -> String {
        let base = match self {
            Self::Github => RELEASES,
            Self::Cnb => CNB,
            Self::Auto => unreachable!(),
        };
        format!("{base}/download/v{version}/{name}")
    }
}

fn check_cnb(policy: &status::Policy) -> Result<Option<Release>> {
    let a = agent(15)?;
    let url = format!("{CNB}/latest/download/latest.json");
    let raw = get(&a, &url, 2097152)?;
    let sig = get(&a, &format!("{url}.sig"), 64)?;
    let r = verified_manifest(raw, sig, KEY)?;
    if !policy.allows(&r.version) {
        return Ok(None);
    }
    let v = Version::parse(&r.version)?;
    ensure!(
        v.pre.is_empty() && v.build.is_empty(),
        "Expected stable CNB release"
    );
    Ok(v.cmp_precedence(&Version::parse(VERSION)?)
        .is_gt()
        .then_some(r))
}

// Results arrive in completion order. Keep the first verified copy on a tie.
fn select(
    results: impl IntoIterator<Item = (Source, Result<Option<Release>>)>,
    auto: bool,
) -> Result<Option<Release>> {
    let mut best: Option<(Version, Release)> = None;
    let mut valid = false;
    let mut errors = Vec::new();
    for (source, result) in results {
        match result {
            Ok(Some(mut r)) => {
                let v = Version::parse(&r.version)?;
                if best
                    .as_ref()
                    .is_none_or(|(prev, _)| v.cmp_precedence(prev).is_gt())
                {
                    r.source = source;
                    r.fallback = auto && v.pre.is_empty();
                    best = Some((v, r));
                }
                valid = true;
            }
            Ok(None) => valid = true,
            Err(e) => errors.push(format!("{source:?}: {e}")),
        }
    }
    ensure!(valid, "{}", errors.join(" · "));
    Ok(best.map(|(_, r)| r))
}
fn check(source: Source, policy: &status::Policy) -> Result<Option<Release>> {
    let (tx, rx) = std::sync::mpsc::channel();
    for &provider in source.order() {
        let policy = policy.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let result = match provider {
                Source::Github => check_github(&policy),
                Source::Cnb => check_cnb(&policy),
                Source::Auto => unreachable!(),
            };
            let _ = tx.send((provider, result));
        });
    }
    drop(tx);
    let deadline = std::time::Instant::now() + Duration::from_secs(35);
    let mut results = Vec::new();
    while results.len() < source.order().len() {
        match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
            Ok(item) => results.push(item),
            Err(_) => {
                if results.is_empty() {
                    anyhow::bail!("Update check timed out")
                }
                break;
            }
        }
    }
    select(results, source == Source::Auto)
}

fn retry<T>(
    first: Source,
    fallback: bool,
    p: &Progress,
    mut attempt: impl FnMut(Source) -> Result<T>,
) -> Result<T> {
    ensure!(!p.cancel.load(Ordering::Relaxed), "Cancelled");
    match attempt(first) {
        Err(e) if fallback && !p.cancel.load(Ordering::Relaxed) => {
            p.bytes.store(0, Ordering::Relaxed);
            let other = if first == Source::Github {
                Source::Cnb
            } else {
                Source::Github
            };
            attempt(other).with_context(|| format!("{first:?}: {e}; {other:?} download failed"))
        }
        result => result,
    }
}

fn check_github(policy: &status::Policy) -> Result<Option<Release>> {
    let a = agent(30)?;
    let tags: Vec<Tag> = serde_json::from_slice(&get(
        &a,
        "https://api.github.com/repos/ioufev/wqshell/releases?per_page=100",
        16 * 1024 * 1024,
    )?)?;
    let Some(v) = policy.github(&tags, &Version::parse(VERSION)?) else {
        return Ok(None);
    };
    let url = format!("{RELEASES}/download/v{v}/latest.json");
    let r = verify(
        get(&a, &url, 2097152)?,
        get(&a, &format!("{url}.sig"), 64)?,
        KEY,
    )?;
    ensure!(v.to_string() == r.version, "Version mismatch");
    Ok(Some(r))
}
#[derive(Default)]
struct Progress {
    preparing: AtomicBool,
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
fn download(r: &Release, p: &Progress) -> Result<install::Prepared> {
    let dir = install::stage().context(
        rust_i18n::t!("Keep the original app name and use a writable installation folder.")
            .into_owned(),
    )?;
    retry(r.source, r.fallback, p, |source| {
        let url = source.url(&r.version, &format!("wqshell-{}.zip", platform()));
        let mut res = agent(900)?.get(&url).call()?;
        ensure!(!p.cancel.load(Ordering::Relaxed), "Cancelled");
        let mut f = std::fs::File::create(dir.path().join("update.zip"))?;
        stream(res.body_mut().as_reader(), &mut f, &r.asset, p)?;
        Ok(f.sync_all()?)
    })?;
    std::fs::write(dir.path().join("latest.json"), &r.raw)?;
    std::fs::write(dir.path().join("latest.json.sig"), &r.sig)?;
    p.preparing.store(true, Ordering::Relaxed);
    ensure!(!p.cancel.load(Ordering::Relaxed));
    install::prepare(dir, r)
        .context(rust_i18n::t!("Check available disk space and download again.").into_owned())
}
fn hex_digest(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    pub(super) fn tag(name: &str, prerelease: bool) -> Tag {
        Tag {
            tag_name: name.into(),
            draft: false,
            prerelease,
            assets: REQUIRED
                .map(|name| Attachment {
                    name: name.into(),
                    size: 64,
                    state: "uploaded".into(),
                })
                .into(),
        }
    }
    #[test]
    fn website_and_client_accept_the_same_tags() {
        let cases: Vec<(String, bool, bool)> =
            serde_json::from_str(include_str!("../../site/scripts/release-cases.json")).unwrap();
        for (name, preview, valid) in cases {
            let t = tag(&name, preview);
            assert_eq!(t.candidate().is_some(), valid && !preview, "{name}");
        }
    }
    #[test]
    fn missing_or_pending_attachments_never_displace_a_complete_release() {
        for i in 0..REQUIRED.len() {
            for fault in 0..4 {
                let mut incomplete = tag("v1.1.0", false);
                match fault {
                    0 => {
                        incomplete.assets.remove(i);
                    }
                    1 => incomplete.assets[i].state = "new".into(),
                    2 => incomplete.assets[i].size = 0,
                    _ => incomplete.assets[i].size = LIMIT + 1,
                }
                let actual = status::Policy::default()
                    .github(&[incomplete, tag("v1.0.0", false)], &Version::new(0, 1, 0));
                assert_eq!(actual, Some(Version::new(1, 0, 0)));
            }
        }
    }
    #[test]
    fn select_by_version_and_channel_not_date() {
        let mut draft = tag("v3.0.0", false);
        draft.draft = true;
        let tags = [
            draft,
            tag("v0.9.0", false),
            tag("v1.0.0-beta.2", true),
            tag("v0.10.0", false),
            tag("v1.0.0-beta.10", true),
        ];
        let current = Version::new(0, 1, 0);
        assert_eq!(
            status::Policy::default().github(&tags, &current),
            Some(Version::new(0, 10, 0))
        );
        assert!(
            status::Policy::default()
                .github(&tags, &Version::new(1, 0, 0))
                .is_none()
        );
    }
}

#[cfg(test)]
mod mirror_tests {
    use super::*;
    #[test]
    fn sources_and_retries() {
        assert_eq!(Source::default().order(), &[Source::Github, Source::Cnb]);
        for s in [Source::Github, Source::Cnb] {
            assert_eq!(s.order(), &[s]);
        }
        assert_eq!(
            Source::Cnb.url("0.1.2", "latest.json"),
            "https://cnb.cool/ioufev/wqshell/-/releases/download/v0.1.2/latest.json"
        );
        let p = Progress::default();
        let mut attempts = vec![];
        let result = retry(Source::Cnb, true, &p, |s| {
            attempts.push(s);
            ensure!(s == Source::Github);
            Ok(42)
        })
        .unwrap();
        assert_eq!(result, 42);
        assert_eq!(attempts, [Source::Cnb, Source::Github]);
        assert!(
            retry(Source::Cnb, false, &p, |s| {
                ensure!(s == Source::Github);
                Ok(())
            })
            .is_err()
        );
        p.cancel.store(true, Ordering::Relaxed);
        assert!(retry(Source::Github, true, &p, |_| Ok(())).is_err());
    }
}

#[cfg(test)]
#[test]
fn parallel_selection_uses_version_then_arrival_order() {
    use Source::*;
    let candidate = |source, v: &str| {
        (
            source,
            Ok(Some(Release {
                source,
                fallback: false,
                version: v.into(),
                zh: String::new(),
                en: String::new(),
                asset: Asset {
                    size: 10,
                    sha256: String::new(),
                },
                raw: vec![],
                sig: vec![],
            })),
        )
    };
    let pick = |a, b| select([a, b], true).unwrap().unwrap();
    let r = pick(candidate(Cnb, "1.2.0"), candidate(Github, "1.2.0"));
    assert_eq!(r.source, Cnb);
    assert!(r.fallback);
    assert_eq!(
        pick(candidate(Cnb, "1.2.0"), candidate(Github, "1.10.0")).source,
        Github
    );
    assert!(!pick(candidate(Github, "2.0.0-rc.1"), candidate(Cnb, "1.2.0")).fallback);
    assert_eq!(
        pick(
            (Github, Err(anyhow::anyhow!("offline"))),
            candidate(Cnb, "1.2.0")
        )
        .source,
        Cnb
    );
    assert!(select([(Github, Err(anyhow::anyhow!("offline")))], false).is_err());
}

#[test]
#[ignore = "contacts the two public release services"]
fn check_public_mirrors() -> Result<()> {
    for source in [Source::Cnb, Source::Github, Source::Auto] {
        let result = check(source, &status::Policy::default())?;
        if let Some(r) = result {
            ensure!(
                Version::parse(&r.version)?
                    .cmp_precedence(&Version::parse(VERSION)?)
                    .is_gt()
            );
        }
    }
    Ok(())
}

pub fn status_text(success: bool) -> String {
    if success {
        rust_i18n::t!("Updated to WqShell")
    } else {
        rust_i18n::t!("Update failed. Check for updates to try again.")
    }
    .into_owned()
}
