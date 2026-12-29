use swole::bench;
fn here() -> String { std::env::current_dir().unwrap().display().to_string() }
fn manifest() -> String { std::env::var("CARGO_MANIFEST_DIR").unwrap() }
#[bench(setup = here)] fn cwd(path: &str) -> String { path.to_owned() }
#[bench(setup = manifest)] fn runtime(path: &str) -> String { path.to_owned() }
#[bench] fn compile_manifest() -> String { env!("CARGO_MANIFEST_DIR").to_owned() }
#[bench] fn compile_out() -> String { env!("OUT_DIR").to_owned() }
#[bench] fn build_script() -> String { env!("BAKED").to_owned() }
fn main() { swole::main() }
