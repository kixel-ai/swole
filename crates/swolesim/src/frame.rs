//! Shared names for Rust functions and mapped objects.

const STANDARD: [&str; 5] = ["core", "alloc", "std", "hashbrown", "__rustc"];
const PRIMITIVES: [&str; 18] = [
	"bool", "char", "str", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
	"f32", "f64", "_",
];

/// Whether a demangled function belongs to guest code rather than system or standard-library code.
#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")),
	allow(dead_code, reason = "used by the Linux simulator implementation")
)]
pub fn guest(name: &str, object: &str) -> bool {
	!name.starts_with("0x")
		&& !system(object)
		&& !standard(&crates(name))
		&& !name.trim_start_matches('<').starts_with("swole::__private::")
}

#[cfg_attr(
	not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")),
	allow(dead_code, reason = "used by the Linux simulator implementation")
)]
fn system(object: &str) -> bool {
	object.starts_with("libc.so")
		|| object.starts_with("libc-") && object.ends_with(".so")
		|| object.starts_with("ld-linux")
		|| object.starts_with("ld-") && object.ends_with(".so")
		|| object == "???"
}

/// Whether a function's Rust path belongs to the standard library.
pub fn standard(crates: &[&str]) -> bool {
	!crates.is_empty() && crates.iter().all(|name| STANDARD.contains(name))
}

/// The Rust crates named by a demangled function path.
pub fn crates(name: &str) -> Vec<&str> {
	if ["__rust_", "__rdl_", "__rg_"]
		.iter()
		.any(|prefix| name.starts_with(prefix))
	{
		return vec!["__rustc"];
	}
	let mut path = name;
	loop {
		let trimmed = path
			.trim_start_matches(['&', '*'])
			.trim_start_matches("mut ")
			.trim_start_matches("const ")
			.trim_start_matches("dyn ");
		if trimmed == path {
			break;
		}
		path = trimmed;
	}
	if path.starts_with(['[', '(']) {
		return vec!["core"];
	}
	if let Some(qualified) = path.strip_prefix('<') {
		let mut depth = 0;
		let mut end = None;
		let mut split = None;
		for (i, c) in qualified.char_indices() {
			match c {
				'<' => depth += 1,
				'>' if depth == 0 => {
					end = Some(i);
					break;
				}
				'>' => depth -= 1,
				' ' if depth == 0 && split.is_none() && qualified[i..].starts_with(" as ") => split = Some(i),
				_ => {}
			}
		}
		let Some(end) = end else {
			return Vec::new();
		};
		return match split {
			Some(split) => [
				crates(&qualified[..split]),
				crates(&qualified[split + " as ".len()..end]),
			]
			.concat(),
			None => crates(&qualified[..end]),
		};
	}
	let first = path.split(['<', ':']).next().unwrap_or(path);
	let rest = &path[first.len()..];
	if rest.starts_with("::") {
		vec![first]
	} else if (rest.is_empty() || rest.starts_with('<')) && PRIMITIVES.contains(&first) {
		vec!["core"]
	} else {
		Vec::new()
	}
}

/// The file name Callgrind uses for an object, without Cargo's build hash.
pub fn object(path: &str) -> String {
	let file = path.rsplit('/').next().unwrap_or(path);
	match file.rsplit_once('-') {
		Some((stem, hash)) if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) => stem.to_owned(),
		_ => file.to_owned(),
	}
}

#[cfg(test)]
mod test {
	use super::*;

	#[test]
	fn names_standard_crates_and_objects() {
		assert!(standard(&crates("alloc::vec::Vec<u8>")));
		assert_eq!(crates("<u64 as a::Encode>::encode"), ["core", "a"]);
		assert!(!standard(&crates("a::decode")));
		assert!(guest("a::decode", "bench"));
		assert!(!guest("malloc", "libc.so.6"));
		assert_eq!(object("/t/release/deps/my-bench-0123456789ABCDEF"), "my-bench");
		assert_eq!(object("/lib/libc.so.6"), "libc.so.6");
	}
}
