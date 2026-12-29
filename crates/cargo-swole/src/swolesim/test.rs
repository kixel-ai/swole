use super::*;
use ::swolesim::{Dump, Report};

#[test]
fn only_measuring_images_must_share_one_libc() {
	let mut images = ["static", "build-id deadbeef"].map(|libc| Report {
		libc: libc.to_owned(),
		..Default::default()
	});
	images[1].dumps.push(Dump::default());
	assert_eq!(measured_libc(&images).unwrap().as_deref(), Some("build-id deadbeef"));
	images[0].dumps.push(Dump::default());
	assert!(measured_libc(&images).unwrap_err().contains("different libc builds"));
}

#[test]
fn every_hidden_feature_is_named() {
	for (leaf, sub, regs) in [(1, 0, &[2][..]), (7, 0, &[1, 2, 3]), (7, 1, &[0, 3])] {
		let kept = ::swolesim::pin_cpuid(leaf, sub, [u32::MAX; 4]);
		for &reg in regs {
			for bit in (0..32).filter(|bit| kept[reg] >> bit & 1 == 0) {
				assert!(
					crate::fingerprint::FEATURES
						.iter()
						.any(|&(_, l, s, r, b)| (l, s, r, b) == (leaf, sub, reg, bit)),
					"CPUID {leaf:#x}.{sub} register {reg} bit {bit} is hidden but unnamed"
				);
			}
		}
	}
}

#[test]
fn mbx_worker_reserves_one_cpu() {
	let command = worker_command(Path::new("/bin/swole"), Some(Path::new("/bin/mbx")));
	let args: Vec<_> = command
		.get_args()
		.map(|arg| arg.to_string_lossy().into_owned())
		.collect();
	assert_eq!(
		args,
		vec!["reserve", "--cpus", "1", "--", "/bin/swole", GRANTED, WORKER]
	);
}
