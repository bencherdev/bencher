import init, { built_in_units, read_expression } from "bencher_valid";
import wasm from "bencher_valid/bencher_valid_bg.wasm?url";

/** What the API reads in an expression, whether or not it parses. */
interface Reading {
	/** The variables it spells. */
	names: string[];
	/** What is wrong with it. */
	fault?: string;
	/** The variable that is all of it. */
	identity?: string;
	/** The same for every expression that calculates the same. */
	calculation?: string;
}

export interface Parser {
	read: (expression: string) => Reading;
	/** The units of every built-in measure. */
	units: readonly string[];
}

/** The parser, once its WASM has loaded. */
export const parser = (): Parser => ({
	read: (expression) => JSON.parse(read_expression(expression)),
	units: built_in_units().split("\n"),
});

export const loadParser = async (): Promise<Parser> => {
	await init({ module_or_path: wasm });
	return parser();
};
