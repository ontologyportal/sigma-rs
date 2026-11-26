fn main() {
    // The GitHub OAuth app's client id is compiled in (see github_auth.rs).
    println!("cargo:rerun-if-env-changed=SIGMA_GITHUB_CLIENT_ID");
    tauri_build::build()
}
