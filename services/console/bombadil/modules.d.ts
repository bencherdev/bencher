/** axe-core as text, which the harness copies beside the specification. */
declare module "*.txt" {
	const text: string;
	export default text;
}

/** What the harness writes for each run, which the specification reads as its `Run`. */
declare module "*/run.json" {
	const run: unknown;
	export default run;
}
