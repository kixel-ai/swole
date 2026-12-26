use super::*;
use crate::__private::{Built, cloned, each, prepared};

#[test]
fn validates_only_the_built_case() {
	let cases = each(0, [0, -1, i128::from(u64::MAX) + 1, 64], |n| {
		prepared(Some(bytes(n)), || Built {
			derived: None,
			sampler: cloned(|| (), |()| ()),
		})
	});
	for case in cases {
		let name = format!("f[{}]", case.arg.as_deref().unwrap());
		let result = case.prepare().build(&name);
		if name == "f[64]" {
			assert_eq!(result.unwrap().0, Some(bytes(64)));
		} else {
			assert_eq!(
				result.err().unwrap(),
				format!("{name}: its bytes is not a positive count, which each call must process")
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
	assert_eq!([make(), make(), make()], [1, 2, 3]);
}

#[test]
#[should_panic(expected = "setup changed throughput between calls")]
fn refuses_a_different_divisor_between_calls() {
	let mut n = 0;
	let (_, mut make) = setup::<(), _>(|| {
		n += 1;
		with_bytes((), n)
	})
	.fresh();
	make();
	make();
}
