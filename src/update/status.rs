//! A signed denylist, independent of the signed package manifests.
//! It never supplies executable URLs or authorizes a downgrade.
use super::*;
use std::collections::HashMap;

const URL: &str = "https://ioufev.github.io/wqshell/release-status.json";
const LIMIT: usize = 128 * 1024;

#[derive(Clone, Default, Deserialize, serde::Serialize)]
pub(super) struct Signed {
    body: String,
    signature: Vec<u8>,
}
#[derive(Clone, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub(super) enum Severity {
    Normal,
    Important,
    Critical,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub version: String,
    pub severity: Severity,
    pub replacement: Option<String>,
    pub reason: HashMap<String, String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct File {
    schema_version: u32,
    revision: u64,
    withdrawn: Vec<Entry>,
}
#[derive(Clone, Default)]
pub(super) struct Policy {
    pub signed: Signed,
    revision: u64,
    entries: HashMap<String, Entry>,
}
fn stable(v: &str) -> Result<Version> {
    let version = Version::parse(v)?;
    ensure!(
        version.pre.is_empty() && version.build.is_empty(),
        "Expected stable version"
    );
    Ok(version)
}
impl Policy {
    fn verify(signed: Signed, key: &[u8]) -> Result<Self> {
        ensure!(signed.body.len() <= LIMIT, "Status too large");
        UnparsedPublicKey::new(&ED25519, key)
            .verify(signed.body.as_bytes(), &signed.signature)
            .map_err(|_| anyhow::anyhow!("Invalid status signature"))?;
        let file: File = serde_json::from_str(&signed.body)?;
        ensure!(
            file.schema_version == 1 && file.revision > 0,
            "Unsupported status"
        );
        let mut entries = HashMap::new();
        for e in file.withdrawn {
            let version = stable(&e.version)?;
            if let Some(next) = &e.replacement {
                ensure!(stable(next)? > version, "Invalid replacement");
            }
            for lang in ["zh-CN", "en"] {
                ensure!(
                    e.reason
                        .get(lang)
                        .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 240),
                    "Missing reason"
                );
            }
            ensure!(
                entries.insert(e.version.clone(), e).is_none(),
                "Duplicate version"
            );
        }
        ensure!(
            !entries.values().any(|e| e
                .replacement
                .as_ref()
                .is_some_and(|v| entries.contains_key(v))),
            "Withdrawn replacement"
        );
        Ok(Self {
            signed,
            revision: file.revision,
            entries,
        })
    }
    pub fn cached(signed: &Signed) -> Self {
        let bundled = Self::verify(
            Signed {
                body: include_str!("../../site/public/release-status.json").into(),
                signature: include_bytes!("../../site/public/release-status.json.sig").to_vec(),
            },
            KEY,
        )
        .unwrap_or_default();
        match Self::verify(signed.clone(), KEY) {
            Ok(cached) => bundled.merge(cached),
            Err(_) => bundled,
        }
    }
    pub fn github(&self, tags: &[Tag], current: &Version) -> Option<Version> {
        tags.iter()
            .filter_map(Tag::candidate)
            .filter(|v| self.allows(&v.to_string()) && v.cmp_precedence(current).is_gt())
            .max()
    }
    pub fn allows(&self, version: &str) -> bool {
        !self.entries.contains_key(version)
    }
    pub fn notice(&self, version: &str) -> Option<&Entry> {
        self.entries
            .get(version)
            .filter(|e| e.severity != Severity::Normal)
    }
    fn merge(self, new: Self) -> Self {
        if new.revision > self.revision && self.entries.keys().all(|k| new.entries.contains_key(k))
        {
            new
        } else {
            self
        }
    }
    pub fn refresh(self) -> Self {
        let fetch = || -> Result<Self> {
            let a = agent(5)?;
            let body = String::from_utf8(get(&a, URL, LIMIT)?)?;
            let signature = get(&a, &format!("{URL}.sig"), 64)?;
            Self::verify(Signed { body, signature }, KEY)
        };
        // Pages can be unavailable on networks where only the CNB mirror works.
        match fetch() {
            Ok(p) => self.merge(p),
            Err(_) => self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };
    #[test]
    fn withdrawals_are_signed_monotonic_and_local() {
        let rng = SystemRandom::new();
        let key =
            Ed25519KeyPair::from_pkcs8(Ed25519KeyPair::generate_pkcs8(&rng).unwrap().as_ref())
                .unwrap();
        let sign = |revision: u64, versions: &[(&str, &str)]| {
            let body=serde_json::json!({"schemaVersion":1,"revision":revision,"withdrawn":versions.iter().map(|(v,level)|serde_json::json!({"version":v,"severity":level,"replacement":"9.0.4","reason":{"en":"Test","zh-CN":"模拟"}})).collect::<Vec<_>>()}).to_string();
            Signed {
                signature: key.sign(body.as_bytes()).as_ref().to_vec(),
                body,
            }
        };
        let verify = |s| Policy::verify(s, key.public_key().as_ref());
        let signed = sign(
            2,
            &[
                ("9.0.1", "normal"),
                ("9.0.2", "important"),
                ("9.0.3", "critical"),
            ],
        );
        let p = verify(signed.clone()).unwrap();
        assert!(p.notice("9.0.1").is_none());
        assert!(!p.allows("9.0.1"));
        assert_eq!(p.notice("9.0.2").unwrap().severity, Severity::Important);
        assert_eq!(p.notice("9.0.3").unwrap().severity, Severity::Critical);
        assert!(p.allows("9.0.4"));
        let tag = super::super::selection_tests::tag;
        let mut list = vec![tag("v9.0.0", false), tag("v9.0.3", false)];
        let old = Version::new(8, 0, 0);
        assert_eq!(
            Policy::default().github(&list, &old),
            Some(Version::new(9, 0, 3))
        );
        assert_eq!(p.github(&list, &old), Some(Version::new(9, 0, 0)));
        assert_eq!(p.github(&list, &Version::new(9, 0, 3)), None);
        list.push(tag("v9.0.4", false));
        assert_eq!(
            p.github(&list, &Version::new(9, 0, 3)),
            Some(Version::new(9, 0, 4))
        );
        assert!(Policy::cached(&Signed::default()).revision > 0);
        assert!(
            !p.clone()
                .merge(verify(sign(1, &[])).unwrap())
                .allows("9.0.2")
        );
        assert!(!p.merge(verify(sign(3, &[])).unwrap()).allows("9.0.2"));
        let mut bad = signed;
        bad.body.push(' ');
        assert!(verify(bad).is_err());
        assert!(verify(sign(4, &[("9.0.5", "critical")])).is_err());
        assert!(verify(sign(4, &[("9.0.1", "other")])).is_err());
    }
}
