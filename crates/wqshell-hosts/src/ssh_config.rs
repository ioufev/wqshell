//! Parse OpenSSH client configuration (~/.ssh/config) for host import.
//!
//! Only the options wqshell can represent are kept: HostName, User, Port,
//! IdentityFile and ProxyJump. Global defaults and Host patterns apply in file
//! order, with the first value winning. Match blocks are skipped.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use crate::model::{AuthMethod, Host};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshConfigEntry {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
}

/// One importable host, plus the info the import dialog needs.
#[derive(Debug, Clone)]
pub struct ImportCandidate {
    pub host: Host,
    /// First ProxyJump hop, still an alias; resolve it after saving.
    pub proxy_jump: Option<String>,
    /// An existing (or earlier) host already has this address+port+username.
    pub duplicate: bool,
}

/// Parse config text into entries, one per non-wildcard Host alias. Repeated
/// aliases merge with first-value-wins, matching OpenSSH semantics.
pub fn parse(text: &str) -> Vec<SshConfigEntry> {
    let directives: Vec<_> = text
        .lines()
        .filter_map(|line| split_keyword(strip_comment(line).trim()))
        .collect();
    let mut by_alias = HashSet::new();
    let mut entries: Vec<_> = directives
        .iter()
        .filter(|(keyword, _)| keyword.eq_ignore_ascii_case("host"))
        .flat_map(|(_, value)| value.split_whitespace().map(unquote))
        .filter(|alias| {
            !alias.is_empty()
                && !alias.starts_with('!')
                && !alias.contains(['*', '?'])
                && by_alias.insert(alias.to_ascii_lowercase())
        })
        .map(|alias| SshConfigEntry {
            alias: alias.to_string(),
            ..Default::default()
        })
        .collect();
    let aliases: Vec<_> = entries
        .iter()
        .map(|e| e.alias.to_ascii_lowercase())
        .collect();
    let mut current: Vec<_> = (0..entries.len()).collect();

    for (keyword, value) in directives {
        match keyword.to_ascii_lowercase().as_str() {
            "host" => {
                let patterns: Vec<_> = value
                    .split_whitespace()
                    .map(unquote)
                    .filter_map(|pattern| {
                        let (pattern, negated) = match pattern.strip_prefix('!') {
                            Some(pattern) => (pattern, true),
                            None => (pattern, false),
                        };
                        // OpenSSH only treats '*' and '?' as wildcard characters.
                        let mut previous = '\0';
                        let pattern: String = pattern
                            .to_ascii_lowercase()
                            .chars()
                            .filter(|&ch| {
                                let keep = ch != '*' || previous != '*';
                                previous = ch;
                                keep
                            })
                            .map(|ch| match ch {
                                '*' | '?' => ch.to_string(),
                                _ => glob::Pattern::escape(&ch.to_string()),
                            })
                            .collect();
                        glob::Pattern::new(&pattern)
                            .ok()
                            .map(|pattern| (pattern, negated))
                    })
                    .collect();
                current.clear();
                for (index, alias) in aliases.iter().enumerate() {
                    let mut matched = false;
                    for (pattern, negated) in &patterns {
                        if pattern.matches(alias) {
                            if *negated {
                                matched = false;
                                break;
                            }
                            matched = true;
                        }
                    }
                    if matched {
                        current.push(index);
                    }
                }
            }
            "match" => current.clear(),
            "hostname" => set_option(
                &mut entries,
                &current,
                value,
                |e| e.hostname.is_some(),
                |e, v| e.hostname = Some(v.to_string()),
            ),
            "user" => set_option(
                &mut entries,
                &current,
                value,
                |e| e.user.is_some(),
                |e, v| e.user = Some(v.to_string()),
            ),
            "port" => {
                if let Ok(port) = value.parse::<u16>()
                    && port > 0
                {
                    set_option(
                        &mut entries,
                        &current,
                        value,
                        |e| e.port.is_some(),
                        |e, _| e.port = Some(port),
                    );
                }
            }
            "identityfile" => set_option(
                &mut entries,
                &current,
                value,
                |e| e.identity_file.is_some(),
                |e, v| e.identity_file = Some(v.to_string()),
            ),
            "proxyjump" => set_option(
                &mut entries,
                &current,
                value,
                |e| e.proxy_jump.is_some(),
                |e, v| e.proxy_jump = Some(v.to_string()),
            ),
            _ => {}
        }
    }
    entries
}

fn set_option(
    entries: &mut [SshConfigEntry],
    current: &[usize],
    value: &str,
    is_set: impl Fn(&SshConfigEntry) -> bool,
    set: impl Fn(&mut SshConfigEntry, &str),
) {
    let value = unquote(value);
    if value.is_empty() {
        return;
    }
    for &ix in current {
        if !is_set(&entries[ix]) {
            set(&mut entries[ix], value);
        }
    }
}

/// Read a config file, expanding Include directives (globs and `~` allowed,
/// relative paths resolve against ~/.ssh like OpenSSH). Missing files are
/// skipped; nesting is limited to keep cycles from looping forever.
pub fn load(path: &Path) -> Result<Vec<SshConfigEntry>> {
    let text = expand_includes(path, 0)?;
    Ok(parse(&text))
}

fn expand_includes(path: &Path, depth: usize) -> Result<String> {
    anyhow::ensure!(
        depth < 8,
        "too many nested Include directives in {}",
        path.display()
    );
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut out = String::new();
    for line in text.lines() {
        let included = split_keyword(strip_comment(line).trim())
            .filter(|(keyword, _)| keyword.eq_ignore_ascii_case("include"));
        let Some((_, value)) = included else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        for pattern in value.split_whitespace() {
            let expanded = expand_tilde(unquote(pattern));
            let candidate = PathBuf::from(&expanded);
            let candidate = if candidate.is_absolute() {
                candidate
            } else {
                ssh_dir().join(candidate)
            };
            let mut matches: Vec<PathBuf> = glob::glob(&candidate.to_string_lossy())
                .with_context(|| format!("invalid Include pattern {expanded}"))?
                .filter_map(|entry| entry.ok())
                .collect();
            matches.sort();
            for matched in matches {
                if matched.is_file() {
                    out.push_str(&expand_includes(&matched, depth + 1)?);
                    out.push('\n');
                }
            }
        }
    }
    Ok(out)
}

fn ssh_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".ssh"))
        .unwrap_or_else(|| PathBuf::from(".ssh"))
}

/// Turn parsed entries into hosts ready to save. Duplicates (same
/// address+port+username, case-insensitive address) are flagged, not dropped,
/// so the dialog can show them unchecked.
pub fn plan_import(entries: &[SshConfigEntry], existing: &[Host]) -> Vec<ImportCandidate> {
    let mut seen: HashSet<(String, u16, String)> = existing
        .iter()
        .map(|h| (h.address.to_lowercase(), h.port, h.username.clone()))
        .collect();
    entries
        .iter()
        .map(|entry| {
            let address = entry
                .hostname
                .clone()
                .unwrap_or_else(|| entry.alias.clone());
            let port = entry.port.unwrap_or(22);
            let username = entry.user.clone().unwrap_or_default();
            let duplicate = !seen.insert((address.to_lowercase(), port, username.clone()));
            let mut host = Host::new(entry.alias.clone(), address, username);
            host.port = port;
            host.auth = match &entry.identity_file {
                Some(path) if !path.eq_ignore_ascii_case("none") => AuthMethod::Key {
                    path: expand_tilde(path),
                },
                _ => AuthMethod::None,
            };
            ImportCandidate {
                host,
                proxy_jump: entry.proxy_jump.as_deref().and_then(first_jump_host),
                duplicate,
            }
        })
        .collect()
}

/// Match a ProxyJump alias against saved hosts by name or address.
pub fn resolve_jump(alias: &str, hosts: &[Host]) -> Option<String> {
    hosts
        .iter()
        .find(|h| h.name == alias || h.address == alias)
        .map(|h| h.id.clone())
}

/// The first hop of a ProxyJump value, stripped of user@ and :port.
fn first_jump_host(value: &str) -> Option<String> {
    let first = value.split(',').next()?.trim();
    if first.is_empty() || first.eq_ignore_ascii_case("none") {
        return None;
    }
    let host = first.rsplit('@').next()?;
    let host = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next()?
    } else {
        match host.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                host
            }
            _ => host,
        }
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

fn expand_tilde(path: &str) -> String {
    let rest = match path {
        "~" => "",
        _ => match path.strip_prefix("~/") {
            Some(rest) => rest,
            None => return path.to_string(),
        },
    };
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home)
            .join(rest)
            .to_string_lossy()
            .into_owned(),
        None => path.to_string(),
    }
}

fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    for (i, &byte) in bytes.iter().enumerate() {
        if byte == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            return &line[..i];
        }
    }
    line
}

fn split_keyword(line: &str) -> Option<(&str, &str)> {
    if line.is_empty() {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let value = line[end..].trim();
    let value = value.strip_prefix('=').unwrap_or(value).trim();
    Some((&line[..end], value))
}

fn unquote(value: &str) -> &str {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_options() {
        let entries = parse(
            "Host web-1\n  HostName 10.0.0.5\n  User deploy\n  Port 2222\n  IdentityFile ~/.ssh/deploy\n  ProxyJump bastion\n",
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0],
            SshConfigEntry {
                alias: "web-1".into(),
                hostname: Some("10.0.0.5".into()),
                user: Some("deploy".into()),
                port: Some(2222),
                identity_file: Some("~/.ssh/deploy".into()),
                proxy_jump: Some("bastion".into()),
            }
        );
    }

    #[test]
    fn first_value_wins_and_aliases_merge() {
        let entries = parse(
            "Host web\n  User first\n  Port 22\nHost web\n  User second\n  Port 2222\n  HostName web.example\n",
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].user.as_deref(), Some("first"));
        assert_eq!(entries[0].port, Some(22));
        assert_eq!(entries[0].hostname.as_deref(), Some("web.example"));
    }

    #[test]
    fn multi_alias_blocks_and_wildcards() {
        let entries = parse(
            "Host alpha beta\n  User ops\nHost *\n  User nobody\nHost web?\n  User nobody\nHost !blocked\n  User nobody\nMatch host foo\n  User nobody\nHost gamma\n  User ops\n",
        );
        let aliases: Vec<_> = entries.iter().map(|e| e.alias.as_str()).collect();
        assert_eq!(aliases, ["alpha", "beta", "gamma"]);
        assert_eq!(entries[0].user.as_deref(), Some("ops"));
        assert_eq!(entries[1].user.as_deref(), Some("ops"));
        assert_eq!(entries[2].user.as_deref(), Some("nobody"));
    }

    #[test]
    fn applies_global_defaults_and_negated_patterns_in_file_order() {
        let entries = parse(concat!(
            "Port 2200\n",
            "Host web** !web-test\n  User deploy\n",
            "Host WEB-PROD web-test\n  User fallback\n  Port 22\n",
            "Host web-prod\n  HostName prod.example\n",
            "Host *\n  IdentityFile ~/.ssh/id_ed25519\n",
        ));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].user.as_deref(), Some("deploy"));
        assert_eq!(entries[0].hostname.as_deref(), Some("prod.example"));
        assert_eq!(entries[1].user.as_deref(), Some("fallback"));
        for entry in entries {
            assert_eq!(entry.port, Some(2200));
            assert_eq!(entry.identity_file.as_deref(), Some("~/.ssh/id_ed25519"));
        }
    }

    #[test]
    fn separators_quotes_comments_and_case() {
        let entries = parse(
            "# comment\nhost=web\n  HOSTNAME \"web.example\" # inline\n  PORT=2222\n  User = deploy\n",
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].hostname.as_deref(), Some("web.example"));
        assert_eq!(entries[0].port, Some(2222));
        assert_eq!(entries[0].user.as_deref(), Some("deploy"));
    }

    #[test]
    fn invalid_port_is_ignored() {
        let entries = parse("Host web\n  Port not-a-number\n  Port 0\n");
        assert_eq!(entries[0].port, None);
    }

    #[test]
    fn proxy_jump_first_hop_variants() {
        assert_eq!(first_jump_host("bastion").as_deref(), Some("bastion"));
        assert_eq!(
            first_jump_host("ops@bastion:2222").as_deref(),
            Some("bastion")
        );
        assert_eq!(
            first_jump_host("a.example, b.example").as_deref(),
            Some("a.example")
        );
        assert_eq!(first_jump_host("none"), None);
        assert_eq!(first_jump_host(""), None);
        assert_eq!(
            first_jump_host("[2001:db8::1]:22").as_deref(),
            Some("2001:db8::1")
        );
        assert_eq!(first_jump_host("host:").as_deref(), Some("host:"));
    }

    #[test]
    fn plan_flags_duplicates_and_maps_auth() {
        let entries = parse(
            "Host web-1\n  HostName 10.0.0.5\n  User deploy\nHost web-1-copy\n  HostName 10.0.0.5\n  User deploy\nHost db\n  HostName DB.internal\nHost keyhost\n  IdentityFile ~/keys/id_ed25519\n",
        );
        let mut existing = Host::new("old-db", "db.internal", "");
        existing.port = 22;
        let plan = plan_import(&entries, &[existing]);
        assert!(!plan[0].duplicate);
        assert!(
            plan[1].duplicate,
            "same address+port+user within the import"
        );
        assert!(
            plan[2].duplicate,
            "matches an existing host, case-insensitively"
        );
        assert!(!plan[3].duplicate);
        assert_eq!(plan[0].host.auth, AuthMethod::None);
        let home = std::env::var("HOME").unwrap();
        assert_eq!(
            plan[3].host.auth,
            AuthMethod::Key {
                path: format!("{home}/keys/id_ed25519")
            }
        );
        assert_eq!(plan[0].host.name, "web-1");
        assert_eq!(plan[0].host.address, "10.0.0.5");
        assert_eq!(plan[0].host.port, 22);
    }

    #[test]
    fn plan_defaults_address_to_alias() {
        let entries = parse("Host plain\n");
        let plan = plan_import(&entries, &[]);
        assert_eq!(plan[0].host.address, "plain");
        assert_eq!(plan[0].host.username, "");
        assert_eq!(plan[0].host.port, 22);
    }

    #[test]
    fn resolve_jump_matches_name_or_address() {
        let by_name = Host::new("bastion", "192.0.2.10", "ops");
        let by_address = Host::new("other", "jump.example", "ops");
        let hosts = vec![by_name.clone(), by_address.clone()];
        assert_eq!(resolve_jump("bastion", &hosts), Some(by_name.id));
        assert_eq!(resolve_jump("jump.example", &hosts), Some(by_address.id));
        assert_eq!(resolve_jump("missing", &hosts), None);
    }

    #[test]
    fn load_expands_includes_with_globs() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("conf.d");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.conf"), "Host alpha\n  HostName alpha.example\n").unwrap();
        std::fs::write(sub.join("b.conf"), "Host beta\n  HostName beta.example\n").unwrap();
        std::fs::write(sub.join("ignored.txt"), "Host nope\n").unwrap();
        let main = dir.path().join("config");
        std::fs::write(
            &main,
            format!(
                "Include {}/*.conf\nInclude {}/missing.conf\nHost gamma\n",
                sub.display(),
                sub.display()
            ),
        )
        .unwrap();
        let entries = load(&main).unwrap();
        let aliases: Vec<_> = entries.iter().map(|e| e.alias.as_str()).collect();
        assert_eq!(aliases, ["alpha", "beta", "gamma"]);
    }

    #[test]
    fn include_first_value_wins_across_files() {
        let dir = tempfile::tempdir().unwrap();
        let inc = dir.path().join("inc");
        std::fs::write(&inc, "Host web\n  User included\n").unwrap();
        let main = dir.path().join("config");
        std::fs::write(
            &main,
            format!("Host web\n  User main\nInclude {}\n", inc.display()),
        )
        .unwrap();
        let entries = load(&main).unwrap();
        assert_eq!(entries[0].user.as_deref(), Some("main"));
    }

    #[test]
    fn self_include_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("config");
        std::fs::write(&main, format!("Include {}\n", main.display())).unwrap();
        assert!(load(&main).is_err());
    }

    #[test]
    fn missing_file_errors() {
        assert!(load(Path::new("/nonexistent/wqshell/config")).is_err());
    }
}
