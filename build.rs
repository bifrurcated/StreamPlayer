fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/desk.rc");
        println!("cargo:rerun-if-changed=assets/desk-icon.ico");
        let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let resource = output.join("stream-player.rc");
        let version = env!("CARGO_PKG_VERSION");
        std::fs::write(
            &resource,
            format!(
                "#define APP_VERSION {},{},{},0\n#define APP_VERSION_TEXT \"{version}\"\n#include \"desk.rc\"\n",
                env!("CARGO_PKG_VERSION_MAJOR"),
                env!("CARGO_PKG_VERSION_MINOR"),
                env!("CARGO_PKG_VERSION_PATCH"),
            ),
        )
        .expect("writing Windows version resource");
        embed_resource::compile(
            resource,
            embed_resource::ParamsIncludeDirs(&["assets"]),
        )
        .manifest_required()
        .expect("compiling Windows application resources");
    }
}
