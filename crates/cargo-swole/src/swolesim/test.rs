use super::*;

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
