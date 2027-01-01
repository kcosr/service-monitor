//! Keep Cargo builds independent of (and unable to overwrite) a developer's web/node_modules.
use std::{env, fs, io, path::Path, process::Command};

fn copy_inputs(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if !entry.file_type()?.is_symlink() {
                copy_inputs(&entry.path(), &to.join(entry.file_name()))?;
            }
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    let root = Path::new(&env::var_os("OUT_DIR").unwrap()).join("web");
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(&root)?;
    for name in [
        "package.json",
        "package-lock.json",
        "tsconfig.json",
        "vite.config.ts",
        "index.html",
        "src",
    ] {
        println!("cargo:rerun-if-changed=web/{name}");
        copy_inputs(&Path::new("web").join(name), &root.join(name))?;
    }
    for args in [
        &[
            "ci",
            "--include=dev",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--prefer-offline",
        ][..],
        &["run", "build"],
    ] {
        let status = Command::new("npm")
            .current_dir(&root)
            .args(args)
            .status()
            .expect("install Node.js 22.13+ and npm to build the dashboard");
        assert!(
            status.success(),
            "dashboard build failed during npm {}",
            args.join(" ")
        );
    }
    Ok(())
}
