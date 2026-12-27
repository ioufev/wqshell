fn main() {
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
    versions.sort_by(|a, b| b.cmp(a));
    assert!(
        versions
            .iter()
            .any(|v| v.to_string() == env!("CARGO_PKG_VERSION")),
        "Missing release notes"
    );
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
    std::fs::write(&resource, format!("1 ICON \"{icon}\"\n"))
        .expect("write the Windows icon resource");

    embed_resource::compile_for(&resource, ["wqshell"], embed_resource::NONE)
        .manifest_required()
        .expect("embed the Windows application icon");
}
