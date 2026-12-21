//! Embed the application manifest: run as the invoking user (never ask for
//! admin, no UI Access), per-monitor DPI aware (v2), long paths.
fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        use embed_manifest::manifest::{DpiAwareness, ExecutionLevel};
        embed_manifest::embed_manifest(
            embed_manifest::new_manifest("Updraft")
                .requested_execution_level(ExecutionLevel::AsInvoker)
                .dpi_awareness(DpiAwareness::PerMonitorV2),
        )
        .expect("unable to embed the manifest");
        // App icon (group 1), made from assets/updraft.ico by tools/make_res.py.
        // rust-lld takes the .res file directly; no resource compiler needed.
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let res = std::path::Path::new(&dir).join("assets").join("updraft.res");
        if res.exists() {
            println!("cargo:rustc-link-arg-bins={}", res.display());
        }
        println!("cargo:rerun-if-changed=assets/updraft.res");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
