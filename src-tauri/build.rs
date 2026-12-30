use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let staging = manifest_dir.join(".bundle_staging");
    let tools_pak = staging.join("tools.pspak.zst");

    println!("cargo:rerun-if-changed=.bundle_staging/tools.pspak.zst");
    println!("cargo:rerun-if-changed=build.rs");

    let embed_tools = env::var("CARGO_FEATURE_EMBED_TOOLS").is_ok();
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut generated = String::new();

    if embed_tools && tools_pak.is_file() {
        let bytes = fs::read(&tools_pak).expect("failed to read .bundle_staging/tools.pspak.zst");
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let hash = hex::encode(hasher.finalize());
        let short_hash = &hash[..16];
        let abs_path = tools_pak.to_string_lossy().replace('\\', "/");
        generated.push_str(&format!(
            "pub const EMBEDDED_TOOLS_PAK: Option<&[u8]> = Some(include_bytes!(r#\"{}\"#));\n",
            abs_path
        ));
        generated.push_str(&format!(
            "pub const EMBEDDED_TOOLS_HASH: &str = \"{}\";\n",
            short_hash
        ));
    } else {
        if embed_tools {
            println!("cargo:warning=embed-tools enabled but .bundle_staging/tools.pspak.zst not found; building without embedded tools.");
        }
        generated.push_str("pub const EMBEDDED_TOOLS_PAK: Option<&[u8]> = None;\n");
        generated.push_str("pub const EMBEDDED_TOOLS_HASH: &str = \"none\";\n");
    }

    fs::write(out_dir.join("embedded_bundle.rs"), generated)
        .expect("failed to write embedded_bundle.rs");

    tauri_build::build();
}
