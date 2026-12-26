use super::*;

fn args(list: &[&str]) -> Vec<String> {
	list.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn refuses_every_short_manifest_spelling_cargo_accepts() {
	for given in [
		["-m", "Cargo.toml"].as_slice(),
		["-mCargo.toml"].as_slice(),
		["-m=Cargo.toml"].as_slice(),
		["-qm", "Cargo.toml"].as_slice(),
		["-vm", "Cargo.toml"].as_slice(),
		["-vvm", "Cargo.toml"].as_slice(),
		["-rm", "Cargo.toml"].as_slice(),
	] {
		let error = format!(
			"unknown argument {}: name the manifest with --manifest-path <path>",
			given[0]
		);
		assert_eq!(manifest_path(&args(given)), Err(error), "{given:?}");
	}
}

#[test]
fn does_not_treat_short_values_as_manifest_flags() {
	for given in [
		["-pm"].as_slice(),
		["-Fm"].as_slice(),
		["-jm"].as_slice(),
		["-Zm"].as_slice(),
		["-p", "m"].as_slice(),
		["-F", "m"].as_slice(),
		["-j", "m"].as_slice(),
		["-Z", "m"].as_slice(),
		["--package", "m"].as_slice(),
		["--features", "m"].as_slice(),
		["--config", "m"].as_slice(),
		["--message-format", "m"].as_slice(),
	] {
		assert_eq!(manifest_path(&args(given)), Ok(None), "{given:?}");
	}
}

#[test]
fn does_not_skip_manifest_or_binary_arguments_after_equals_values() {
	assert_eq!(
		manifest_path(&args(&["--features=m", "--manifest-path", "Cargo.toml"])),
		Ok(Some("Cargo.toml"))
	);
	assert_eq!(
		manifest_path(&args(&["--features=m", "-m", "Cargo.toml"])),
		Err("unknown argument -m: name the manifest with --manifest-path <path>".to_owned())
	);
	assert_eq!(manifest_path(&args(&["--features=m", "--", "-m"])), Ok(None));
}

#[test]
fn keeps_long_manifest_forms_and_ignores_binary_arguments() {
	assert_eq!(
		manifest_path(&args(&["--manifest-path", "Cargo.toml"])),
		Ok(Some("Cargo.toml"))
	);
	assert_eq!(
		manifest_path(&args(&["--manifest-path=Cargo.toml", "--", "-m"])),
		Ok(Some("Cargo.toml"))
	);
}
