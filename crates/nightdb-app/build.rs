use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/icon.rc");
    println!("cargo:rerun-if-changed=../../locales");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
        let res_path = out_dir.join("icon.res");

        // Try standard Windows SDK rc.exe (or Embarcadero rc.exe in PATH)
        let status = Command::new("rc.exe")
            .args([
                "/fo",
                res_path.to_str().unwrap(),
                "assets/icon.rc",
            ])
            .status();

        if let Ok(s) = status
            && s.success()
            && res_path.exists()
        {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        } else {
            println!("cargo:warning=rc.exe failed or not found; .exe icon not embedded");
        }
    }
}
