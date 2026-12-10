fn main() {
    embed_open_source_notices();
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
            .join("rssh.rc");
    std::fs::write(&resource, format!("1 ICON \"{icon}\"\n"))
        .expect("write the Windows icon resource");

    embed_resource::compile_for(&resource, ["rssh"], embed_resource::NONE)
        .manifest_required()
        .expect("embed the Windows application icon");
}

fn embed_open_source_notices() {
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    let font_notices = Path::new("assets/fonts/licenses");
    println!("cargo:rerun-if-changed={}", font_notices.display());
    let mut fonts = std::fs::read_dir(font_notices)
        .expect("read bundled font notices")
        .map(|entry| entry.expect("read font notice entry").path())
        .filter(|path| {
            matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("md" | "txt")
            )
        })
        .collect::<Vec<_>>();
    fonts.sort();

    let mut notices = String::new();
    for path in [
        PathBuf::from("ACKNOWLEDGMENTS.md"),
        PathBuf::from("LICENSE"),
        PathBuf::from("vendor/gpui-pre/LICENSE-APACHE"),
        PathBuf::from("vendor/russh-sftp/LICENSE"),
        PathBuf::from("assets/licenses/tree-sitter-nginx-MIT.txt"),
        PathBuf::from("assets/licenses/libgit2-GPL2-linking-exception.txt"),
        PathBuf::from("assets/licenses/openssl-Apache-2.0.txt"),
    ]
    .into_iter()
    .chain(fonts)
    {
        println!("cargo:rerun-if-changed={}", path.display());
        let contents = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read notice {}: {error}", path.display()));
        writeln!(notices, "{}\n\n{}\n", path.display(), contents.trim_end())
            .expect("append open-source notice");
    }

    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo output directory"));
    std::fs::write(out.join("open-source-notices.txt"), notices)
        .expect("write embedded open-source notices");
}
