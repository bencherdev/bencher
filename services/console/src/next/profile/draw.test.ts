import { expect, test } from "vitest";
import { labelOf } from "./draw";

test.each([
	["whole when it fits", "core::iter::fold", 16, "core::iter::fold"],
	["its last segment when it does not", "core::iter::fold", 15, "…fold"],
	[
		"the start of that when even it does not",
		"a::calculate_sum",
		8,
		"calcula…",
	],
	["nothing when there is no room to read", "main", 2, ""],
	[
		"its own segment, not one of its type's",
		"core::ptr::drop_in_place<alloc::vec::Vec<u8>>",
		36,
		"…drop_in_place<alloc::vec::Vec<u8>>",
	],
	["the method of a trait's", "<a::T as b::Trait>::go", 10, "…go"],
	[
		"a closure with what holds it",
		"a::b::run::{{closure}}",
		20,
		"…run::{{closure}}",
	],
	["a Go method with its package", "github.com/x/y.(*T).M", 12, "…y.(*T).M"],
	["a method without its package", "com.a.b.Reader.readAll", 12, "…readAll"],
	[
		"a closure with its function, in dots",
		"main.run.func1.2",
		12,
		"…run.func1.2",
	],
	[
		"a compiler's copy with its function",
		"read_all.part.0",
		14,
		"read_all.part…",
	],
	[
		"a Rust symbol without its hash",
		"core::ptr::drop_in_place::h0123456789abcdef",
		20,
		"…drop_in_place",
	],
	["what follows an arrow", "f<fn() -> a::B>::call", 10, "…call"],
])("labels a frame with %s", (_, name, letters, label) => {
	expect(labelOf(name, letters)).toBe(label);
});
