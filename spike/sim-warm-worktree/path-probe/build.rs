fn main() {
    let dir = std::env::current_dir().unwrap();
    println!("cargo:rustc-env=BAKED={dir}");
    println!("cargo:rustc-env=IS_PROBE={}", dir.ends_with("probe"));
}
