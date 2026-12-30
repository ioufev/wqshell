use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn build_version() -> String {
    println!("cargo:rerun-if-env-changed=WQSHELL_RELEASE");
    let base = env!("CARGO_PKG_VERSION");
    if std::env::var("WQSHELL_RELEASE").as_deref() == Ok("1") {
        return base.to_owned();
    }
    // Track both branch changes and commits, including in linked worktrees.
    let mut refs = vec!["HEAD".to_owned(), format!("refs/tags/v{base}")];
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        refs.push(branch);
    }
    refs.push("packed-refs".into());
    for name in refs {
        if let Some(path) = git(&["rev-parse", "--git-path", &name])
            && std::path::Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    let mut v = semver::Version::parse(base).unwrap();
    v.patch += 1;
    let sha = git(&["rev-parse", "--short=7", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let count = git(&["rev-list", "--count", &format!("v{base}..HEAD")])
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    format!("{}.{}.{}-dev.{count}+{sha}", v.major, v.minor, v.patch)
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(embedded_updater)");
    println!("cargo:rerun-if-env-changed=WQSHELL_UPDATER_EXE");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        if let Ok(path) = std::env::var("WQSHELL_UPDATER_EXE") {
            println!("cargo:rerun-if-changed={path}");
            println!("cargo:rustc-cfg=embedded_updater");
        } else if std::env::var("WQSHELL_RELEASE").as_deref() == Ok("1") {
            panic!("Use the Windows packaging script to embed the updater")
        }
    }
    let version = build_version();
    println!("cargo:rustc-env=WQSHELL_VERSION={version}");
    println!("cargo:rerun-if-changed=changelog");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let mut versions: Vec<_> = std::fs::read_dir("changelog")
        .unwrap()
        .filter_map(|d| {
            d.ok()?
                .file_name()
                .to_str()?
                .parse::<semver::Version>()
                .ok()
        })
        .collect();
    versions.retain(|v| !v.pre.as_str().starts_with("dev."));
    versions.sort_by(|a, b| b.cmp(a));
    if std::env::var("WQSHELL_RELEASE").as_deref() == Ok("1") {
        assert!(
            versions
                .iter()
                .any(|v| v.to_string() == env!("CARGO_PKG_VERSION")),
            "Missing release notes"
        );
    }
    for lang in ["zh-CN", "en"] {
        let mut text = String::new();
        for version in &versions {
            let notes = std::fs::read_to_string(format!("changelog/{version}/{lang}.md"))
                .expect("Missing translation");
            text.push_str(&format!("# {version}\n{notes}\n"));
        }
        std::fs::write(out.join(format!("changes-{lang}.md")), text).unwrap();
    }

    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon = std::path::PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory"),
    )
    .join("assets/icon.ico");
    let icon = icon
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let resource =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"))
            .join("wqshell.rc");
    let v = semver::Version::parse(&version).unwrap();
    let build = v
        .pre
        .as_str()
        .strip_prefix("dev.")
        .and_then(|n| n.parse::<u16>().ok())
        .unwrap_or(0);
    let numeric = format!("{},{},{},{}", v.major, v.minor, v.patch, build);
    std::fs::write(
        &resource,
        format!(
            r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904b0"
  BEGIN
   VALUE "FileVersion", "{version}\0"
   VALUE "ProductVersion", "{version}\0"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409, 1200
 END
END
"#
        ),
    )
    .expect("write the Windows icon resource");

    embed_resource::compile_for(&resource, ["wqshell"], embed_resource::NONE)
        .manifest_required()
        .expect("embed the Windows application icon");
}
