use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", dir.display()))
        .map(|r| r.expect("read_dir entry"))
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .unwrap_or_else(|e| panic!("failed to stat {}: {e}", path.display()));
        if meta.file_type().is_symlink() {
            panic!(
                "refusing to embed symlink `{}` from web/build",
                path.display()
            );
        }
        if meta.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_files(root, &path, out);
        } else if meta.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            let rel = path
                .strip_prefix(root)
                .expect("strip web/build prefix")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}

fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let dest = out_dir.join("embedded_web_assets.rs");

    if env::var_os("CARGO_FEATURE_EMBED_WEB").is_none() {
        fs::write(
            &dest,
            "pub const EMBEDDED_WEB_ASSETS: &[(&str, &[u8])] = &[];\n",
        )
        .expect("write empty embedded_web_assets.rs");
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let web_build = manifest_dir.join("../../web/build");
    println!("cargo:rerun-if-changed={}", web_build.display());

    let index_html = web_build.join("index.html");
    if !index_html.is_file() {
        panic!(
            "feature `embed-web` requires `{}` to exist; run `pnpm --dir web build` first",
            index_html.display()
        );
    }

    let canonical_root = fs::canonicalize(&web_build).expect("canonicalize web/build");
    let mut files = Vec::new();
    collect_files(&canonical_root, &canonical_root, &mut files);

    let mut code = String::from("pub const EMBEDDED_WEB_ASSETS: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        code.push_str(&format!(
            "    ({rel:?}, include_bytes!({:?})),\n",
            abs.to_string_lossy()
        ));
    }
    code.push_str("];\n");

    fs::write(&dest, code).expect("write embedded_web_assets.rs");
}
