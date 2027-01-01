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

#[cfg(target_arch = "x86_64")]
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

#[cfg(target_arch = "x86_64")]
#[test]
fn avx512f_without_bw_hides_dependent_features() {
	let f = 1 << 16;
	let bw = 1 << 30;
	let kept = ::swolesim::pin_cpuid(
		7,
		0,
		[
			0,
			f | (1 << 17) | (1 << 21) | (1 << 26) | (1 << 27) | (1 << 28) | (1 << 31),
			(1 << 1) | (1 << 6) | (1 << 11) | (1 << 12) | (1 << 14),
			(1 << 2) | (1 << 3) | (1 << 8) | (1 << 23),
		],
	);
	assert_eq!(
		kept[1] & (f | (1 << 17) | (1 << 21) | (1 << 26) | (1 << 27) | (1 << 28) | (1 << 31)),
		0
	);
	assert_eq!(kept[2], 0);
	assert_eq!(kept[3], 0);
	let kept_with_bw = ::swolesim::pin_cpuid(7, 0, [0, f | bw, 0, 0]);
	assert_eq!(kept_with_bw[1] & (f | bw), f | bw);
}

#[test]
fn mbx_worker_reserves_one_cpu() {
	let command = worker_command(Path::new("/bin/swole"), Some(Path::new("/bin/mbx")));
	let args: Vec<_> = command
		.get_args()
		.map(|arg| arg.to_string_lossy().into_owned())
		.collect();
	assert_eq!(args, vec!["reserve", "--cpus", "1", "--", "/bin/swole", GRANTED]);
}

#[test]
fn swolesim_binds_dynamic_symbols_before_guest_start() {
	let mut command = Command::new("/bin/true");
	command.env("LD_BIND_NOW", "0");
	let env = guest_environment(&command);
	assert!(env.iter().any(|value| value == b"LD_BIND_NOW=1"));
	assert!(!env.iter().any(|value| value == b"LD_BIND_NOW=0"));
}

#[test]
fn swolesim_launch_layout_includes_forced_bind_mode() {
	let mut command = Command::new("/bin/true");
	command.env_remove("LD_BIND_NOW");
	let inherited = launch_layout(crate::launched(&command).keys().map(|name| name.as_os_str()));
	assert_ne!(guest_layout(&command), inherited);
}
