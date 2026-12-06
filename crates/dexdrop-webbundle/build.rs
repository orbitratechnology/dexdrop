//! Embeds the finished web build named by `DEXDROP_WEB_BUNDLE` (a folder:
//! `nsh package app --target web`, then `deploy/web/finish.py`), each file
//! gzipped. Without it the bundle is empty (development builds, the web
//! build itself) and sharing with a browser says it is not in this build.

use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};

include!("src/kinds.rs");

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=DEXDROP_WEB_BUNDLE");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let mut code = String::from("&[\n");
    if let Some(root) = env::var_os("DEXDROP_WEB_BUNDLE").map(PathBuf::from) {
        println!("cargo:rerun-if-changed={}", root.display());
        let mut found = Vec::new();
        files(&root, &mut found);
        let assets = out_dir.join("assets");
        let _ = fs::create_dir_all(&assets);
        for (n, path) in found.iter().enumerate() {
            let rel = path
                .strip_prefix(&root)
                .expect("inside")
                .to_string_lossy()
                .replace('\\', "/");
            if left_out(&rel) {
                continue;
            }
            println!("cargo:rerun-if-changed={}", path.display());
            let bytes = fs::read(path).expect("a file of the web build");
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            gz.write_all(&bytes).expect("gzip");
            let gz = gz.finish().expect("gzip");
            let file = assets.join(format!("{n}.gz"));
            fs::write(&file, gz).expect("write");
            code.push_str(&format!(
                "    Asset {{ path: {:?}, mime: {:?}, gz: include_bytes!({:?}) }},\n",
                format!("/{rel}"),
                mime_of(&rel),
                file.display().to_string(),
            ));
        }
    }
    code.push(']');
    fs::write(out_dir.join("bundle.rs"), code).expect("write bundle.rs");
}
