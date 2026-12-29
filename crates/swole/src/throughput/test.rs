use super::*;
use crate::__private::{Built, each, plain, prepared};

#[test]
fn validates_only_the_built_case() {
	let cases = each(0, [0, -1, i128::from(u64::MAX) + 1, 64], |n| {
		prepared(Some(bytes(n)), || Built {
			derived: None,
			sampler: plain(|| ()),
		})
	});
	for case in cases {
		let name = format!("f[{}]", case.arg.as_deref().unwrap());
		let result = case.prepare().build(&name);
		if name == "f[64]" {
			assert_eq!(result.unwrap().0, Some(bytes(64).unwrap()));
		} else {
			assert_eq!(
				result.err().unwrap(),
				if name == "f[0]" {
					format!("{name}: throughput must be positive, got 0")
				} else {
					format!("{name}: throughput must be a positive integer (got negative or out-of-range value)")
				}
			);
		}
	}
}

#[test]
fn by_value_uses_every_fixture_once() {
	let mut built = 0;
	let (throughput, mut make) = setup::<i32, _>(|| {
		built += 1;
		with_items(built, 3)
	})
	.fresh();
	assert_eq!(throughput, Some(items(3)));
	assert_eq!([make(), make(), make()], [Ok(1), Ok(2), Ok(3)]);
}

#[test]
fn refuses_a_different_divisor_between_calls() {
	let mut n = 0;
	let (_, mut make) = setup::<(), _>(|| {
		n += 1;
		with_bytes((), n * 2)
	})
	.fresh();
	assert_eq!(make(), Ok(()));
	assert_eq!(
		make().unwrap_err(),
		"setup changed throughput between calls from 2 bytes to 4 bytes"
	);
}
