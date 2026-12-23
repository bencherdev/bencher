// Every character that is not drawn, or that changes how its neighbors are: controls, line breaks, marks of direction, and the rest that show nothing. A name that spells out a code is not to be taken for one.
const UNSEEN =
	/[\p{Cc}\p{Cf}\p{Co}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]|^\p{M}|\\(?=u\{)/gu;
const BLANK = /^[\p{Zs}\u2800]+$/u;

/** A name from the file as it may be shown: a character that would hide, or reorder the text beside it, is written as its code instead. */
export const shown = (name: string): string =>
	name.replace(
		BLANK.test(name) ? /./gsu : UNSEEN,
		(character) => `\\u{${(character.codePointAt(0) ?? 0).toString(16)}}`,
	);
