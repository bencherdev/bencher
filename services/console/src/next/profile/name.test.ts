import { expect, test } from "vitest";
import { shown } from "./name";

test.each([
	["a line break", "a\nb", "a\\u{a}b"],
	["an escape", "a\u001b[31mb", "a\\u{1b}[31mb"],
	["a direction override", "a\u202eb", "a\\u{202e}b"],
	["a direction isolate", "a\u2066b", "a\\u{2066}b"],
	["a right-to-left mark", "a\u200fb", "a\\u{200f}b"],
	["a line separator", "a\u2028b", "a\\u{2028}b"],
	["a paragraph separator", "a\u2029b", "a\\u{2029}b"],
	["a character of private use", "a\ue000b", "a\\u{e000}b"],
	["a space of no width", "a\u200bb", "a\\u{200b}b"],
	["a letter that draws nothing", "a\u3164b", "a\\u{3164}b"],
	["a tag past the first plane", "a\u{e0041}b", "a\\u{e0041}b"],
	["half of a character", "a\ud800b", "a\\u{d800}b"],
	["an accent with no letter before it", "\u0301a", "\\u{301}a"],
	["a byte order mark", "\ufefffoo", "\\u{feff}foo"],
	["each space of a name of spaces", "  ", "\\u{20}\\u{20}"],
	["a name of blank Braille", "\u2800", "\\u{2800}"],
	[
		"the backslash of a name that spells a code",
		"\\u{202e}a",
		"\\u{5c}u{202e}a",
	],
])("writes %s as its code", (_, name, text) => {
	expect(shown(name)).toBe(text);
});

test.each([
	"<alloc::vec::Vec<T, A> as core::ops::Drop>::drop",
	"main.(*Parser[...]).next·f",
	"std::operator<< <std::char_traits<char>>",
	"résumé",
	"C:\\\\users\\\\main.c",
	"計算する",
	"<img src=x onerror=alert(1)>",
])("leaves %s as it is", (name) => {
	expect(shown(name)).toBe(name);
});
