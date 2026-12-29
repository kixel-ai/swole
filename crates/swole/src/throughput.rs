//! How much one call processes, declared on a case or returned with its input.

/// A setup result that also declares how much each call processes.
/// Construct it with [`with_bytes`] or [`with_items`]. The benchmark and its steps
/// receive the inner `T` as usual.
pub struct WithThroughput<T> {
	value: T,
	throughput: Declaration,
}

/// Return `value` from setup and declare that each call processes `n` bytes.
/// The count must be positive, fit a `u64`, and stay the same for every call of this case.
/// Omit `bytes` and `items` from the benchmark attribute.
pub fn with_bytes<T>(value: T, n: impl TryInto<u64>) -> WithThroughput<T> {
	WithThroughput {
		value,
		throughput: bytes(n),
	}
}

/// Like [`with_bytes`], for `n` items per call.
pub fn with_items<T>(value: T, n: impl TryInto<u64>) -> WithThroughput<T> {
	WithThroughput {
		value,
		throughput: items(n),
	}
}

/// Keep errors until the selected case has a name to report.
pub type Declaration = Result<Throughput, &'static str>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Throughput {
	pub(crate) unit: &'static str,
	pub(crate) amount: std::num::NonZeroU64,
}

fn throughput(unit: &'static str, n: impl TryInto<u64>) -> Declaration {
	let n = n
		.try_into()
		.map_err(|_| "throughput must be a positive integer (got negative or out-of-range value)")?;
	let amount = std::num::NonZeroU64::new(n).ok_or("throughput must be positive, got 0")?;
	Ok(Throughput { unit, amount })
}

pub fn bytes(n: impl TryInto<u64>) -> Declaration {
	throughput("bytes", n)
}

pub fn items(n: impl TryInto<u64>) -> Declaration {
	throughput("items", n)
}

/// For a path like `str::len`, leave the call at the expansion site so Rust can
/// coerce the argument (e.g. `&&str` to `&str`). A count takes precedence via
/// the inherent method and doesn't even need the argument to be cloneable.
pub struct Amount<T>(pub T);

impl<N: TryInto<u64>> Amount<N> {
	pub fn resolve<A>(self, _: &A) -> (impl FnOnce(()) -> N, ()) {
		(move |()| self.0, ())
	}
}

pub trait ByArg<A, F> {
	fn resolve(self, arg: &A) -> (F, A);
}

impl<A: Clone, F> ByArg<A, F> for Amount<F> {
	fn resolve(self, arg: &A) -> (F, A) {
		(self.0, arg.clone())
	}
}

// An exact match on &&Setup catches the wrapper before dereferencing to &Setup.
pub struct PlainSetup;
pub struct HasThroughput;
pub trait CheckHasThroughput {
	fn check_no_throughput(&self) -> HasThroughput;
}
impl<I: ?Sized, F: FnOnce() -> WithThroughput<T>, T> CheckHasThroughput for &Setup<I, F> {
	fn check_no_throughput(&self) -> HasThroughput {
		HasThroughput
	}
}
pub trait CheckPlainSetup {
	fn check_no_throughput(&self) -> PlainSetup;
}
impl<I: ?Sized, F> CheckPlainSetup for Setup<I, F> {
	fn check_no_throughput(&self) -> PlainSetup {
		PlainSetup
	}
}
#[diagnostic::on_unimplemented(
	message = "throughput is already declared on `#[bench]`",
	note = "remove `with_bytes`/`with_items` from `setup` or remove `bytes`/`items` from `#[bench]`"
)]
pub trait NoDualThroughput {}
impl NoDualThroughput for PlainSetup {}
pub fn require_plain_setup<T: NoDualThroughput>(_: T) {}

/// Prefer the benchmark's input type for an unconstrained setup like
/// `Default::default`. If the output is already a different type (a Vec for
/// a slice, or a wrapped fixture), the trait's `infer` leaves it alone.
pub struct Setup<I: ?Sized, F>(F, std::marker::PhantomData<fn(&I)>);

pub fn setup<I: ?Sized, F>(make: F) -> Setup<I, F> {
	Setup(make, std::marker::PhantomData)
}

impl<T, F: FnOnce() -> T> Setup<T, F> {
	pub fn infer(self) -> Self {
		self
	}
}

/// The inherent methods unwrap a fixture with a count. Plain setups pass through unchanged.
pub trait IntoInput<T, F>: Sized {
	fn infer(self) -> Self {
		self
	}

	fn kept(self) -> (Option<Declaration>, T);
	fn fresh(self) -> (Option<Declaration>, impl FnMut() -> Result<T, String>)
	where
		F: FnMut() -> T;
}

impl<I: ?Sized, T, F: FnOnce() -> T> IntoInput<T, F> for Setup<I, F> {
	fn kept(self) -> (Option<Declaration>, T) {
		(None, (self.0)())
	}

	fn fresh(self) -> (Option<Declaration>, impl FnMut() -> Result<T, String>)
	where
		F: FnMut() -> T,
	{
		let mut make = self.0;
		(None, move || Ok(make()))
	}
}

impl<I: ?Sized, T, F: FnOnce() -> WithThroughput<T>> Setup<I, F> {
	pub fn kept(self) -> (Option<Declaration>, T) {
		let WithThroughput { value, throughput } = (self.0)();
		(Some(throughput), value)
	}

	/// A by-value setup still runs once per call. Use the first input for the
	/// first call and check later ones against the one divisor we report.
	pub fn fresh(mut self) -> (Option<Declaration>, impl FnMut() -> Result<T, String>)
	where
		F: FnMut() -> WithThroughput<T>,
	{
		let WithThroughput { value, throughput } = (self.0)();
		let mut first = Some(value);
		(Some(throughput), move || {
			if let Some(value) = first.take() {
				return Ok(value);
			}
			let next = (self.0)();
			let (expected, actual) = (throughput?, next.throughput?);
			if actual != expected {
				return Err(format!(
					"setup changed throughput between calls from {} {} to {} {}",
					expected.amount, expected.unit, actual.amount, actual.unit
				));
			}
			Ok(next.value)
		})
	}
}

#[cfg(test)]
mod test;
