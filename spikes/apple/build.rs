fn main() {
	cc::Build::new().file("probe.c").compile("probe");
	println!("cargo:rerun-if-changed=probe.c");
}
