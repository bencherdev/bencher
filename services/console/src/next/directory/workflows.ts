const COMMENT = /(^|\s)#.*$/gm;

/** The Bencher CLI's `run`, on 1 line or continued on the next, or the action that installs it. */
const BENCHER =
	/\bbencher(?:[ \t]|\\\r?\n)+run\b|\buses:\s*["']?bencherdev\/bencher@/;

/** Whether a GitHub workflow runs Bencher: not whether it, a job, or a step has the name. */
export const runsBencher = (workflow: string): boolean =>
	BENCHER.test(workflow.replace(COMMENT, ""));
