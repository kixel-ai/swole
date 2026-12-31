//! The `#[bench]` attribute of swole: it keeps the function as written and
//! registers it as a benchmark at link time. Its docs are the harness's.

use proc_macro2::{TokenStream, TokenTree};
use quote::{ToTokens, quote};
use syn::{Error, Expr, FnArg, ItemFn, Safety, Type, TypeReference};

/// See the [swole guide](https://docs.rs/swole/) for target setup and benchmark examples.
#[proc_macro_attribute]
pub fn bench(attr: proc_macro::TokenStream, item: proc_macro::TokenStream) -> proc_macro::TokenStream {
	expand(attr.into(), item.into())
		.unwrap_or_else(Error::into_compile_error)
		.into()
}

/// What the attribute declares.
#[derive(Default)]
struct Options {
	/// The arguments, one case each, as an expression a `for` loop takes.
	args: Option<Expr>,
	/// The function that builds the benchmark's input, from its argument when it has args.
	setup: Option<Expr>,
	/// Build the input to one call, possibly borrowing from setup's output.
	each: Option<syn::Path>,
	/// The benchmark takes Iterations last and returns its own Duration.
	self_timed: bool,
	/// A step on setup's output before each call, neither counted nor timed.
	before: Option<Expr>,
	/// A step on setup's output after each call, neither counted nor timed.
	after: Option<Expr>,
	/// What each call processes, `bytes` or `items`, and how many: a count or, with args, a
	/// function of the case's argument.
	throughput: Option<(&'static str, Expr)>,
}

fn options(attr: TokenStream) -> syn::Result<Options> {
	let mut options = Options::default();
	let parser = syn::meta::parser(|meta| {
		let (slot, name) = if meta.path.is_ident("setup") {
			(&mut options.setup, "setup")
		} else if meta.path.is_ident("each") {
			if options.each.is_some() {
				return Err(meta.error("each is given twice"));
			}
			options.each = Some(meta.value()?.parse()?);
			return Ok(());
		} else if meta.path.is_ident("self_timed") {
			if options.self_timed {
				return Err(meta.error("self_timed is given twice"));
			}
			options.self_timed = true;
			return Ok(());
		} else if meta.path.is_ident("before") {
			(&mut options.before, "before")
		} else if meta.path.is_ident("after") {
			(&mut options.after, "after")
		} else if meta.path.is_ident("args") {
			if options.args.is_some() {
				return Err(meta.error("args is given twice"));
			}
			options.args = Some(meta.value()?.parse()?);
			return Ok(());
		} else if let Some(unit) = ["bytes", "items"].into_iter().find(|unit| meta.path.is_ident(unit)) {
			if options.throughput.is_some() {
				return Err(meta.error("#[bench] takes one of bytes and items, once"));
			}
			let amount = meta.value()?.parse()?;
			let invalid = match peel(&amount) {
				Expr::Lit(syn::ExprLit {
					lit: syn::Lit::Int(n), ..
				}) => n.base10_parse::<u128>().is_ok_and(|value| value == 0),
				Expr::Unary(neg) if matches!(neg.op, syn::UnOp::Neg(_)) => matches!(
					peel(&neg.expr),
					Expr::Lit(syn::ExprLit {
						lit: syn::Lit::Int(_),
						..
					})
				),
				_ => false,
			};
			if invalid {
				return Err(Error::new_spanned(amount, format!("{unit} must be a positive integer")));
			}
			options.throughput = Some((unit, amount));
			return Ok(());
		} else {
			return Err(meta.error("#[bench] takes args, setup, each, before, after, self_timed, and bytes or items"));
		};
		if slot.is_some() {
			return Err(meta.error(format!("{name} is given twice")));
		}
		*slot = Some(meta.value()?.parse()?);
		Ok(())
	});
	syn::parse::Parser::parse2(parser, attr)?;
	Ok(options)
}

/// How the benchmark takes its input.
enum Pass {
	/// By value, moving it in.
	Value,
	/// By shared reference, the harness keeping it until the count has stopped.
	Shared,
	/// By mutable reference, the same.
	Mut,
}

/// The reference `ty` is, through the parentheses or the invisible group a `macro_rules` type is in.
fn reference(ty: &Type) -> Option<&TypeReference> {
	match ty {
		Type::Reference(reference) => Some(reference),
		Type::Paren(inner) => reference(&inner.elem),
		Type::Group(inner) => reference(&inner.elem),
		_ => None,
	}
}

/// Whether a type's tokens hold `impl`, a keyword only `impl Trait` puts there.
fn names_impl(ty: TokenStream) -> bool {
	ty.into_iter().any(|token| match token {
		TokenTree::Group(group) => names_impl(group.stream()),
		TokenTree::Ident(ident) => ident == "impl",
		_ => false,
	})
}

/// Whether calling `function` directly types it: a path or a typed closure, which also coerces what
/// it takes, such as a `&&str` to the `&str` that `str::len` takes. A closure with a parameter of no
/// type, or `_`, or `&_`, or an expression that makes the function, needs a helper's signature instead.
fn direct(function: &Expr) -> bool {
	match peel(function) {
		Expr::Path(_) => true,
		Expr::Closure(closure) => closure.inputs.iter().all(|input| match input {
			syn::Pat::Type(typed) => {
				let ty = reference(&typed.ty).map_or(&typed.ty, |reference| &reference.elem);
				!matches!(**ty, Type::Infer(_))
			}
			_ => false,
		}),
		_ => false,
	}
}

/// `expr` out of its parentheses, or the invisible group a `macro_rules` expression is in.
fn peel(expr: &Expr) -> &Expr {
	match expr {
		Expr::Paren(inner) => peel(&inner.expr),
		Expr::Group(inner) => peel(&inner.expr),
		_ => expr,
	}
}

fn expand(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
	let options = options(attr)?;
	let function: ItemFn = syn::parse2(item)?;
	let sig = &function.sig;
	let refuse = |tokens: &dyn quote::ToTokens, what: &str| Err(Error::new_spanned(tokens, what));
	if let Some(token) = &sig.asyncness {
		return refuse(
			token,
			"a benchmark cannot be async. For exact `sim` counts, build a runtime with \
			 `tokio::runtime::Builder::new_current_thread()` in setup and call `block_on` in the benchmark",
		);
	}
	if let Safety::Unsafe(token) = &sig.safety {
		return refuse(token, "a benchmark cannot be unsafe: wrap the unsafe calls inside it");
	}
	if !sig.generics.params.is_empty() || sig.generics.where_clause.is_some() {
		return refuse(&sig.generics, "a benchmark cannot be generic: give each type its own");
	}
	if let Some(variadic) = &sig.variadic {
		return refuse(variadic, "a benchmark cannot be variadic");
	}
	let mut typed = Vec::new();
	for input in &sig.inputs {
		match input {
			FnArg::Receiver(receiver) => return refuse(receiver, "a benchmark is a free function, not a method"),
			FnArg::Typed(param) if names_impl(param.ty.to_token_stream()) => {
				return refuse(&param.ty, "a benchmark cannot be generic: name its parameter's type");
			}
			FnArg::Typed(param) => typed.push(param),
		}
	}
	// Only the attribute selects the timer. Rust checks the last parameter and return type
	// through the function pointer below, including when either is an alias.
	let timed = options.self_timed;
	if timed && typed.pop().is_none() {
		return refuse(
			sig,
			"#[bench(self_timed)] takes swole::Iterations as its last parameter",
		);
	}
	if let Some(extra) = typed.get(1) {
		return refuse(
			*extra,
			"a benchmark takes one input at most, then swole::Iterations for #[bench(self_timed)]",
		);
	}
	let param = typed.first().copied();
	if let Some(each) = &options.each {
		if options.setup.is_none() {
			return refuse(each, "each requires setup to supply the state it prepares a call from");
		}
		if timed || options.before.is_some() || options.after.is_some() {
			return refuse(each, "each cannot be combined with before, after, or self_timed");
		}
	}
	// Without setup the argument moves in as args holds it, whatever its type; with setup,
	// a reference borrows setup's output, which the harness drops after the count stops.
	let borrows = param.and_then(|param| reference(&param.ty));
	let pass = param.map(|_| match (borrows, &options.setup) {
		(Some(reference), Some(_)) if reference.mutability.is_some() => Pass::Mut,
		(Some(_), Some(_)) => Pass::Shared,
		_ => Pass::Value,
	});
	match (&param, &options.args, &options.setup) {
		(Some(param), None, None) => {
			return refuse(
				*param,
				"nothing supplies this parameter: declare args, setup, or self_timed in #[bench]",
			);
		}
		(None, Some(args), None) => return refuse(args, "the benchmark takes no parameter for its argument"),
		(None, _, Some(setup)) => return refuse(setup, "the benchmark takes no parameter for setup's output"),
		_ => {}
	}
	if let (Some(reference), None) = (borrows, &options.setup)
		&& reference.mutability.is_some()
	{
		return refuse(
			reference,
			"args without setup copies or clones each argument, which `&mut` does not support: \
			 take the argument by value, or add `setup = ...` to build an input to borrow across calls",
		);
	}
	for step in [&options.before, &options.after].into_iter().flatten() {
		if timed {
			return refuse(step, "a benchmark that times itself takes its own steps between calls");
		}
		if !matches!(pass, Some(Pass::Shared | Pass::Mut)) {
			return refuse(
				step,
				"a step runs on setup's output between calls, which the benchmark must borrow: one that takes it by value gets a new one each call",
			);
		}
	}

	let ident = &sig.ident;
	let h = quote!(::swole::__private);
	// Locals hygienic to the expansion, so no item of the same name, such as a benchmark
	// named `input`, is shadowed by them.
	let local = |name: &str| proc_macro2::Ident::new(name, proc_macro2::Span::mixed_site());
	let (input, arg, iterations) = (local("input"), local("arg"), local("iterations"));
	// Called through a pointer the optimizer cannot see through, the benchmark compiles on
	// its own, as written: inlined, an input whose address escaped to `black_box` here would
	// be reloaded around every `black_box` inside it. The pointer's parameter is the
	// benchmark's own type, which an argument's literal would otherwise infer, such as `i32`
	// for `[1000]`. Its return is too, which ties an output that borrows to the input of each
	// call, as `_` cannot; only an `impl Trait`, which a pointer cannot name, is left to infer.
	let abi = &sig.abi;
	let ty = param.map(|param| &param.ty);
	let signature = if timed {
		let input = ty.map(|ty| quote!(#ty,));
		quote!(#abi fn(#input ::swole::Iterations) -> ::core::time::Duration)
	} else {
		let returns = match &sig.output {
			syn::ReturnType::Type(arrow, ty) if names_impl(ty.to_token_stream()) => quote!(#arrow _),
			output => quote!(#output),
		};
		quote!(#abi fn(#ty) #returns)
	};
	let pointer = local("function");
	// Type-check without calling the benchmark. A borrowed output stays inside the closure.
	let check_output = (!timed).then(|| {
		let parameter = ty.map(|ty| quote!(#input: #ty));
		let value = ty.map(|_| quote!(#input));
		quote! {
			let _ = |#parameter| {
				use #h::{CheckFuture as _, CheckNotFuture as _};
				#h::require_not_future((&&#h::output(#ident(#value))).check_future());
			};
		}
	});
	let mut passed = Vec::new();
	match &pass {
		None => {}
		Some(Pass::Value) => passed.push(quote!(#h::black_box(#input))),
		Some(Pass::Shared) => passed.push(quote!(#h::black_box(&*#input))),
		Some(Pass::Mut) => passed.push(quote!(#h::black_box(&mut *#input))),
	}
	if timed {
		passed.push(quote!(#iterations));
	}
	let call = quote!(#h::black_box(#pointer)(#(#passed),*));
	let taken = options
		.args
		.as_ref()
		.map(|_| quote!(::core::clone::Clone::clone(&#arg)));
	// Called directly, a function coerces what it takes; otherwise a helper's signature types it.
	let apply = |function: &Expr, taken: Option<TokenStream>| match taken {
		Some(taken) if !direct(function) => quote!(#h::apply(#taken, #function)),
		_ => quote!((#function)(#taken)),
	};
	// Keep a borrowed input across calls. For a by-value setup, keep its builder.
	let (source, derived, declared) = (local("source"), local("derived"), local("declared"));
	let setup = if let Some(setup) = &options.setup {
		// With each, setup builds the state once. The parameter only describes the prepared value.
		let make = if options.each.is_some() {
			let made = apply(setup, options.args.as_ref().map(|_| quote!(#arg)));
			quote!(#h::setup::<(), _>(move || #made))
		} else if let Some(reference) = borrows {
			let ty = &reference.elem;
			let made = apply(setup, options.args.as_ref().map(|_| quote!(#arg)));
			quote!(#h::setup::<#ty, _>(move || #made).infer())
		} else {
			let ty = &*param.expect("a setup has a parameter").ty;
			// Made once for every call, so one a block makes keeps its state.
			let make = match &taken {
				_ if direct(setup) => {
					let made = apply(setup, taken.clone());
					quote!(move || #made)
				}
				Some(taken) => {
					let f = local("f");
					quote!({
						let mut #f = #h::typed(&#arg, #setup);
						move || #f(#taken)
					})
				}
				None => quote!(#setup),
			};
			quote!(#h::setup::<#ty, _>(#make).infer())
		};
		let method = if options.each.is_some() || borrows.is_some() {
			quote!(kept)
		} else {
			quote!(fresh)
		};
		let checked = if options.throughput.is_some() {
			let builder = local("setup");
			quote!({
				use #h::{CheckHasThroughput as _, CheckPlainSetup as _};
				let #builder = #make;
				#h::require_plain_setup((&&#builder).check_no_throughput());
				#builder
			})
		} else {
			make
		};
		quote! {
			use #h::IntoInput as _;
			let (#derived, #source) = #checked.#method();
		}
	} else if timed {
		let cloned = taken.clone().unwrap_or_else(|| quote!(()));
		quote! {
			let #derived = ::core::option::Option::None;
			let #source = move || ::core::result::Result::Ok(#cloned);
		}
	} else {
		quote!(let #derived = ::core::option::Option::None;)
	};
	let step = |step: &Option<Expr>| match (step, &pass) {
		(Some(step), Some(Pass::Shared)) if direct(step) => {
			quote!(#h::step(&#source, |#input: &mut _| (#step)(&*#input)))
		}
		(Some(step), Some(Pass::Shared)) => quote!(#h::step_shared(&#source, #step)),
		(Some(step), _) if direct(step) => quote!(#h::step(&#source, |#input: &mut _| (#step)(#input))),
		(Some(step), _) => quote!(#h::step(&#source, #step)),
		(None, _) => quote!(::core::option::Option::None),
	};
	let (before_step, after_step) = (step(&options.before), step(&options.after));
	let (before, after, measure) = (local("before"), local("after"), local("measure"));
	let sampler = match (&pass, timed, &options.each) {
		(Some(pass), _, Some(prepare)) => {
			let (state, step) = (local("state"), local("step"));
			let value = match pass {
				Pass::Value => quote!(#step),
				Pass::Shared => quote!(&#step),
				Pass::Mut => quote!(&mut #step),
			};
			let mutable = matches!(pass, Pass::Mut).then(|| quote!(mut));
			// Keep the borrow local to this invocation. Only the duration escapes, so even a
			// step borrowing the state mutably can drop after the output and before the next call.
			quote!(#h::per_call(#source, move |#state, #measure| {
				let #mutable #step = #prepare(#state);
				let #input: #ty = #h::black_box(#value);
				#measure.run(move || #h::black_box(#pointer)(#input))
			}))
		}
		(None, false, _) => quote!(#h::plain(move || #call)),
		(None, true, _) => quote!(#h::fresh_timed(#source, move |(), #iterations| #call)),
		// Resolve the method here, where Rust knows the concrete argument type.
		(Some(Pass::Value), false, _) if options.setup.is_none() => quote!({
			use #h::BuildArgument as _;
			#h::argument(#arg, move |#input| #call).sampler()
		}),
		(Some(Pass::Value), false, _) => quote!(#h::fresh(#source, move |#input| #call)),
		(Some(Pass::Value), true, _) => quote!(#h::fresh_timed(#source, move |#input, #iterations| #call)),
		// The output may borrow from the input, so each closure ends with it, rather than return it.
		(Some(_), false, _) => quote!({
			let (#before, #after) = (#before_step, #after_step);
			#h::kept(
				#source,
				#h::output_drop(|#input| #pointer(#input)),
				move |#input: &mut _| #h::discard(#call),
				move |#input: &mut _, #measure| #measure.run(|| #call),
				#before,
				#after,
			)
		}),
		(Some(_), true, _) => quote!(#h::kept_timed(#source, move |#input: &mut _, #iterations| #call)),
	};
	// Evaluate an attribute before the selected case's setup takes the argument.
	let throughput = match &options.throughput {
		Some((unit, amount)) => {
			let unit = proc_macro2::Ident::new(unit, proc_macro2::Span::call_site());
			// A closure with a parameter of no type, or `_`, learns it from the helper's signature;
			// otherwise let Rust distinguish a count from a function, calling it here
			// so the argument can coerce, e.g. from `&&str` to `&str` for `str::len`.
			let amount = match taken {
				Some(taken) if matches!(peel(amount), Expr::Closure(_)) && !direct(amount) => {
					apply(amount, Some(taken))
				}
				Some(_) => {
					let (f, value) = (local("f"), local("value"));
					quote!({
						use #h::ByArg as _;
						let (mut #f, #value) = #h::Amount(#amount).resolve(&#arg);
						#f(#value)
					})
				}
				None => quote!(#amount),
			};
			quote!(::core::option::Option::Some(#h::#unit(#amount)))
		}
		None => quote!(::core::option::Option::None),
	};
	let build = quote!({
		let #declared = #throughput;
		#h::prepared(#declared, move || {
			#setup
			#h::Built { derived: #derived, sampler: #sampler }
		})
	});
	// Take the pointer once and capture it in the call closure. Two casts of the function
	// item can name different copies of its code in different codegen units.
	let entry = quote!(#pointer as *const () as usize);
	let cases = match &options.args {
		Some(args) => quote!(#h::each(#entry, #args, move |#arg| #build)),
		None => quote!(#h::single(#entry, move || #build)),
	};
	let span = ident.span();
	let registration = quote::quote_spanned! {span=>
		const _: () = {
			::core::assert!(
				#h::relative(::core::file!()),
				"a benchmark's file must be relative to its workspace, as Cargo builds a member's: \
				 build it from the workspace that holds it, or remap its path with --remap-path-prefix",
			);
			#h::inventory::submit! {
				#h::Bench {
					file: ::core::file!(),
					module: ::core::module_path!(),
					name: ::core::stringify!(#ident),
					cases: || {
						let #pointer = #ident as #signature;
						#check_output
						#cases
					},
				}
			}
		};
	};
	Ok(quote! {
		#function
		#registration
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	fn error(attr: &str, item: &str) -> String {
		match expand(attr.parse().unwrap(), item.parse().unwrap()) {
			Ok(_) => panic!("#[bench({attr})] {item} expanded"),
			Err(err) => err.to_string(),
		}
	}

	fn expands(attr: &str, item: &str) -> String {
		let attr: TokenStream = attr.parse().unwrap();
		let item: TokenStream = item.parse().unwrap();
		expand(attr, item).unwrap().to_string()
	}

	#[test]
	fn refuses_what_it_cannot_call() {
		let err = error("bytes = 00", "fn f() {}");
		assert!(err.contains("bytes must be a positive integer"), "{err}");
		let err = error("", "async fn f() {}");
		assert!(err.contains("cannot be async"), "{err}");
		assert!(err.contains("tokio::runtime::Builder::new_current_thread()"), "{err}");
		assert!(err.contains("setup") && err.contains("block_on"), "{err}");

		for (attr, item, message) in [
			("", "unsafe fn f() {}", "cannot be unsafe"),
			("", "fn f<T>() {}", "cannot be generic"),
			("", "fn f() where u8: Copy {}", "cannot be generic"),
			("", "fn f(&self) {}", "not a method"),
			("args = [1]", "fn f(a: impl Copy) {}", "cannot be generic"),
			("args = [1]", "fn f(a: u8, b: u8) {}", "one input at most"),
			("", "fn f(a: u8) {}", "nothing supplies this parameter"),
			("args = [1]", "fn f() {}", "no parameter for its argument"),
			("setup = s", "fn f() {}", "no parameter for setup's output"),
			(
				"arg = [1]",
				"fn f(a: u8) {}",
				"takes args, setup, each, before, after, self_timed",
			),
			("bytes = 1, items = 1", "fn f() {}", "one of bytes and items, once"),
			("bytes = 1, bytes = 2", "fn f() {}", "one of bytes and items, once"),
			("args = [1], args = [2]", "fn f(a: u8) {}", "args is given twice"),
			("setup = a, setup = b", "fn f(a: u8) {}", "setup is given twice"),
			("each = a, each = b", "fn f(a: u8) {}", "each is given twice"),
			("each = a", "fn f(a: u8) {}", "each requires setup"),
			("setup = s, each = a, before = b", "fn f(a: &u8) {}", "each cannot"),
			("setup = s, after = b, each = a", "fn f(a: &u8) {}", "each cannot"),
			(
				"setup = s, each = a, self_timed",
				"fn f(a: &u8, n: Runs) {}",
				"each cannot",
			),
			(
				"self_timed, self_timed",
				"fn f(n: Runs) {}",
				"self_timed is given twice",
			),
			(
				"setup = s, before = a, before = b",
				"fn f(a: &mut u8) {}",
				"before is given twice",
			),
			(
				"setup = s, before = b",
				"fn f(a: u8) {}",
				"which the benchmark must borrow",
			),
			(
				"args = [1], after = b",
				"fn f(a: &u8) {}",
				"which the benchmark must borrow",
			),
			("before = b", "fn f() {}", "which the benchmark must borrow"),
			("", "fn f(n: Iterations) {}", "nothing supplies"),
			("self_timed", "fn f() {}", "takes swole::Iterations"),
			(
				"args = [1]",
				"fn f(a: &mut u8) {}",
				"copies or clones each argument, which `&mut` does not support",
			),
			(
				"args = [1], before = b",
				"fn f(a: (&'static mut u8)) {}",
				"add `setup = ...` to build an input to borrow",
			),
			(
				"self_timed, setup = s, after = b",
				"fn f(a: &mut u8, n: Iterations) -> Duration {}",
				"takes its own steps",
			),
			(
				"args = [1]",
				"fn f(a: u8, b: u8, n: Iterations) -> Duration {}",
				"one input at most",
			),
		] {
			let err = error(attr, item);
			assert!(err.contains(message), "#[bench({attr})] {item}: {err}");
		}
		for item in ["fn f(a: &[impl Copy]) {}", "fn f(a: Option<impl Copy>) {}"] {
			let err = error("args = [1]", item);
			assert!(err.contains("cannot be generic"), "{item}: {err}");
		}
	}

	#[test]
	fn passes_setup_output_as_the_parameter_takes_it() {
		let h = ":: swole :: __private ::";
		let by = |item: &str| expands("setup = s", item);
		let kept = by("fn f(x: &mut X) {}");
		assert!(
			kept.contains(&format!(
"{h} kept (source , {h} output_drop (| input | function (input)) , move | input : & mut _ | {h} discard ({h} black_box (function) ({h} black_box (& mut * input))) , move | input : & mut _ , measure | measure . run (|| {h} black_box (function) ({h} black_box (& mut * input))) , before , after ,)"
			)),
			"{kept}"
		);
		assert!(by("fn f(x: &X) {}").contains("black_box (& * input)"));
		let value = by("fn f(x: X) {}");
		assert!(
			value.contains(&format!("{h} fresh (source , move | input | ")),
			"{value}"
		);
		assert!(value.contains(&format!("({h} black_box (input))")), "{value}");
		// Without setup, the sampler owns the argument. Each call obscures both
		// the function and the argument, even for a pure benchmark.
		let arg = expands("args = [\"a\"]", "fn f(x: &str) {}");
		assert!(arg.contains(&format!("{h} argument (arg , move | input |")), "{arg}");
		assert!(
			arg.contains(&format!("{h} black_box (function) ({h} black_box (input))")),
			"{arg}"
		);
		let none = expands("", "extern \"C\" fn f() {}");
		assert!(none.contains(&format!("{h} plain (move ||")), "{none}");
		assert!(none.contains("function = f as extern \"C\" fn () ;"), "{none}");
		// A borrowed input is set up once, from the argument itself.
		let both = expands("args = SIZES, setup = s", "fn f(x: &X) {}");
		assert!(both.contains("move || (s) (arg)) . infer () . kept ()"), "{both}");
		// And by value, each call's from a clone of it.
		let fresh = expands("args = SIZES, setup = s", "fn f(x: X) {}");
		assert!(
			fresh.contains("move || (s) (:: core :: clone :: Clone :: clone (& arg))) . infer () . fresh ()"),
			"{fresh}"
		);
	}

	#[test]
	fn passes_steps_the_input_as_the_benchmark_borrows_it() {
		let shared = expands("setup = s, before = b, after = a", "fn f(x: &X) {}");
		assert!(
			shared.contains("step (& source , | input : & mut _ | (b) (& * input))"),
			"{shared}"
		);
		assert!(
			shared.contains("step (& source , | input : & mut _ | (a) (& * input))"),
			"{shared}"
		);
		let exclusive = expands("setup = s, before = b", "fn f(x: &mut X) {}");
		assert!(
			exclusive.contains("step (& source , | input : & mut _ | (b) (input))"),
			"{exclusive}"
		);
	}

	#[test]
	fn points_to_a_function_that_returns_what_it_declares() {
		for (item, pointer) in [
			("fn f(x: &str) -> &str {}", "fn (& str) -> & str ;"),
			("fn f(x: &[u8]) -> Vec<&[u8]> {}", "fn (& [u8]) -> Vec < & [u8] > ;"),
			("fn f(x: &X) -> (u8, [impl Copy; 2]) {}", "fn (& X) -> _ ;"),
		] {
			let expanded = expands("setup = s", item);
			assert!(
				expanded.contains(&format!("let function = f as {pointer}")),
				"{expanded}"
			);
		}
	}

	#[test]
	fn types_a_closure_through_a_helper_unless_it_names_its_own() {
		let h = ":: swole :: __private ::";
		// Setup takes the argument itself for a borrowed input, and a clone for one moved in.
		let kept = expands("args = [1], setup = | n | make(n)", "fn f(x: &X) {}");
		assert!(
			kept.contains(&format!(
				"move || {h} apply (arg , | n | make (n))) . infer () . kept ()"
			)),
			"{kept}"
		);
		let fresh = expands("args = [1], setup = | n : _ | make(n)", "fn f(x: X) {}");
		assert!(
			fresh.contains(&format!(
				"({{ let mut f = {h} typed (& arg , | n : _ | make (n)) ; move || f (:: core :: clone :: Clone :: clone (& arg)) }}) . infer () . fresh ()"
			)),
			"{fresh}"
		);
		let typed = expands("args = [1], setup = | n : u8 | make(n)", "fn f(x: &X) {}");
		assert!(
			typed.contains("move || (| n : u8 | make (n)) (arg)) . infer ()"),
			"{typed}"
		);
		let made = expands("setup = { made() }", "fn f(x: X) {}");
		assert!(made.contains("({ made () }) . infer () . fresh ()"), "{made}");
		let reference = expands("setup = s, before = | x : &mut _ | x.go()", "fn f(x: &mut X) {}");
		assert!(
			reference.contains(&format!("{h} step (& source , | x : & mut _ | x . go ())")),
			"{reference}"
		);
		let none = expands("setup = || make()", "fn f(x: &X) {}");
		assert!(none.contains("move || (| | make ()) ()) . infer ()"), "{none}");

		// A step is passed whole, so one a block makes keeps its state, and by the helper that
		// types its parameter as the benchmark borrows it.
		let steps = |item| expands("setup = s, before = | x | x.go(), after = { made() }", item);
		let shared = steps("fn f(x: &X) {}");
		assert!(
			shared.contains(&format!(
				"({h} step_shared (& source , | x | x . go ()) , {h} step_shared (& source , {{ made () }}))"
			)),
			"{shared}"
		);
		let exclusive = steps("fn f(x: &mut X) {}");
		assert!(
			exclusive.contains(&format!(
				"({h} step (& source , | x | x . go ()) , {h} step (& source , {{ made () }}))"
			)),
			"{exclusive}"
		);
	}

	#[test]
	fn self_timed_checks_the_signature_through_its_pointer() {
		let h = ":: swole :: __private ::";
		let none = expands("self_timed", "fn f(n: Runs) -> Duration {}");
		assert!(
			none.contains("function = f as fn (:: swole :: Iterations) -> :: core :: time :: Duration"),
			"{none}"
		);
		assert!(
			none.contains(&format!(
				"{h} fresh_timed (source , move | () , iterations | {h} black_box (function) (iterations))"
			)),
			"{none}"
		);
		let kept = expands(
			"setup = s, self_timed",
			"fn f(x: &mut X, n: swole::Iterations) -> std::time::Duration {}",
		);
		assert!(
			kept.contains(&format!(
				"{h} kept_timed (source , move | input : & mut _ , iterations | {h} black_box (function) ({h} black_box (& mut * input) , iterations))"
			)),
			"{kept}"
		);
		let arg = expands("args = [1], self_timed", "fn f(x: u64, n: Iterations) -> Duration {}");
		assert!(
			arg.contains("fresh_timed (source , move | input , iterations |"),
			"{arg}"
		);
	}
}
