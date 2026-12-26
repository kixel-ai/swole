//! How much one call processes, declared on a case or returned with its input.

/// A setup result that also declares how much each call processes.
/// Construct it with [`with_bytes`] or [`with_items`]. The benchmark and its steps
/// receive the inner `T` as usual.
pub struct WithThroughput<T> {
	value: T,
	throughput: Throughput,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Throughput {
	pub(crate) unit: &'static str,
	// An unrepresentable amount fails the same check as zero, once we know the case's name.
	pub(crate) amount: u64,
}

pub fn bytes(n: impl TryInto<u64>) -> Throughput {
	Throughput {
		unit: "bytes",
		amount: n.try_into().unwrap_or(0),
	}
}

pub fn items(n: impl TryInto<u64>) -> Throughput {
	Throughput {
		unit: "items",
		amount: n.try_into().unwrap_or(0),
	}
}

/// Give an untyped closure like `|s| s.len()` its parameter type.
pub fn amount<A: Clone, N>(arg: &A, amount: impl FnOnce(A) -> N) -> N {
	amount(arg.clone())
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

	fn kept(self) -> (Option<Throughput>, T);
	fn fresh(self) -> (Option<Throughput>, F);
}

impl<I: ?Sized, T, F: FnOnce() -> T> IntoInput<T, F> for Setup<I, F> {
	fn kept(self) -> (Option<Throughput>, T) {
		(None, (self.0)())
	}

	fn fresh(self) -> (Option<Throughput>, F) {
		(None, self.0)
	}
}

impl<I: ?Sized, T, F: FnOnce() -> WithThroughput<T>> Setup<I, F> {
	pub fn kept(self) -> (Option<Throughput>, T) {
		let WithThroughput { value, throughput } = (self.0)();
		(Some(throughput), value)
	}

	/// A by-value setup still runs once per call. Use the first input for the
	/// first call and check later ones against the one divisor we report.
	pub fn fresh(mut self) -> (Option<Throughput>, impl FnMut() -> T)
	where
		F: FnMut() -> WithThroughput<T>,
	{
		let WithThroughput { value, throughput } = (self.0)();
		let mut first = Some(value);
		(Some(throughput), move || {
			first.take().unwrap_or_else(|| {
				let next = (self.0)();
				assert_eq!(next.throughput, throughput, "setup changed throughput between calls");
				next.value
			})
		})
	}
}

#[cfg(test)]
mod test;
