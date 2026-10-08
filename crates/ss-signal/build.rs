// Ensures `frontend/dist` exists so `rust-embed` compiles even before the viewer was built
// with `pnpm -C frontend build`. A placeholder page explains what to do.
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist = manifest.join("../../frontend/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if !dist.join("index.html").exists() {
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(
            dist.join("index.html"),
            "<!doctype html><meta charset=utf-8><title>screen-share</title>\
             <p>Viewer bundle not built. Run <code>pnpm -C frontend install &amp;&amp; pnpm -C frontend build</code> \
             and rebuild the Rust binary.</p>",
        )
        .unwrap();
    }
}
