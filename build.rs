fn main() {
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
