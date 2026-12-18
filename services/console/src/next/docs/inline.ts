// The minifier the build already runs, loaded when a page renders: only a
// prerendered page inlines a script, so a server bundle never carries it.
const MINIFIER = "rolldown/experimental";

type Minify = (filename: string, code: string) => { code: string };

let minify: Promise<Minify | undefined> | undefined;

/**
 * An inline script that calls `run` with the arguments written in `args`,
 * minified, so a page carries no more of its source than it needs. A script
 * that throws stops itself, never the page.
 */
export const inlineScript = async (
	run: (...args: never[]) => unknown,
	args: string,
): Promise<string> => {
	const source = `try{(${run})(${args})}catch(_){}`;
	minify ??= import(/* @vite-ignore */ MINIFIER).then(
		({ minifySync }) => minifySync as Minify,
		() => undefined,
	);
	try {
		return (await minify)?.("inline.js", source).code.trim() ?? source;
	} catch {
		return source;
	}
};

/** The page's storage in an inline script's arguments, or none where reading it throws. */
export const STORAGE = "(()=>{try{return localStorage}catch(_){}})()";
