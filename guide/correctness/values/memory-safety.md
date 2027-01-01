# Rust: memory safety

`unsafe` is the code the compiler can't check, and `unsafe_code` warns of it. What the exception for hardware looks
like, with `std::arch`:

```rust
/// Takes whole blocks into the state.
trait Compress {
	fn compress(&self, state: &mut State, blocks: &[Block]);
}

struct Portable;

/// Made by `detect` alone: whoever holds one has a processor with these instructions.
struct ShaNi(());

impl ShaNi {
	fn detect() -> Option<ShaNi> {
		(is_x86_feature_detected!("sha") && is_x86_feature_detected!("sse4.1")).then_some(ShaNi(()))
	}
}

impl Compress for ShaNi {
	#[expect(unsafe_code, reason = "the processor's SHA instructions, 4 times as fast as the safe code")]
	fn compress(&self, state: &mut State, blocks: &[Block]) {
		// SAFETY: a `ShaNi` exists only where the processor has every feature the function is compiled for.
		unsafe { sha_ni::compress(state, blocks) }
	}
}
```

- **The seam is a trait** ([seams](../../conventions/design/seams.md)), and the type carries the proof: with a private field,
  only `detect` makes one. No `cfg(target_arch)` or feature name stands outside its module and the one place that picks.
  Write the tests as a function over `impl Compress`, and call it for each.
- **The function is safe inside.** Since Rust 1.87 the intrinsics that only take values are safe to call in a function
  with the matching `#[target_feature]`, so only the call to that function is `unsafe`. Make vectors from values
  (`_mm_set_epi32`), not from pointers, until a measurement says that it costs something.
- **Name every feature.** The ones the call checks are the ones in `#[target_feature(enable = "...")]`, no fewer.
- **`deny`, not `forbid`, in such a crate.** `#![deny(unsafe_code)]` still refuses the next one; `forbid` would refuse
  the `#[expect]` too.
- **Inline assembly and FFI aren't part of this.** They are one more step away from what the compiler checks; the
  intrinsics come first.
