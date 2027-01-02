import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, expect, test } from "vitest";

const SCRIPT = fileURLToPath(new URL("./summary.js", import.meta.url));

let dir: string;
beforeEach(() => {
	dir = mkdtempSync(join(tmpdir(), "slowest-"));
});
afterEach(() => rmSync(dir, { recursive: true }));

/** What the script writes for the report at `path`: the job's summary after a line of a step before it, and its log. */
const run = (tool: string, path: string) => {
	const summary = join(dir, "summary.md");
	writeFileSync(summary, "A step before it\n");
	const log = execFileSync(process.execPath, [SCRIPT, tool, path], {
		encoding: "utf8",
		env: { ...process.env, GITHUB_STEP_SUMMARY: summary },
	});
	return { log, summary: readFileSync(summary, "utf8") };
};

/** A report that the tool wrote in `/tmp/console`, as if it ran in this directory. */
const sample = (name: string) => {
	const text = readFileSync(new URL(name, import.meta.url), "utf8");
	const path = join(dir, name);
	writeFileSync(path, text.replaceAll("/tmp/console", process.cwd()));
	return path;
};

// Each sample has a test whose name tries to leave its cell and to write a workflow command.

test("nextest: a retried test warns, and its seconds are those of all its tries", () => {
	expect(run("nextest", sample("nextest.xml"))).toMatchInlineSnapshot(`
		{
		  "log": "::warning::Passed only on a retry: sample::named bad\`</code><img src=x>|%250A::error::"y" &amp; 'z'
		Wrote the summary of 4 tests.
		",
		  "summary": "A step before it
		### Failed: 1

		<ul>
		<li><code>sample tests::fails</code></li>
		</ul>

		### Passed only on a retry: 1

		<ul>
		<li><code>sample::named bad\`&lt;/code&gt;&lt;img src=x&gt;|%0A::error::"y" &amp;amp; 'z'</code></li>
		</ul>

		### Slowest tests

		The whole run took 0.4 s.

		<table>
		<tr><th>Seconds</th><th>Test</th></tr>
		<tr><td>0.4</td><td><code>sample::named bad\`&lt;/code&gt;&lt;img src=x&gt;|%0A::error::"y" &amp;amp; 'z'</code></td></tr>
		<tr><td>0.3</td><td><code>sample tests::slow</code></td></tr>
		<tr><td>0.2</td><td><code>sample tests::fails</code></td></tr>
		<tr><td>0.0</td><td><code>sample tests::quick</code></td></tr>
		</table>
		",
		}
	`);
});

test("Vitest: a file that does not load is among the failed", () => {
	expect(run("vitest", sample("vitest.json"))).toMatchInlineSnapshot(`
		{
		  "log": "Wrote the summary of 5 tests.
		",
		  "summary": "A step before it
		### Failed: 2

		<ul>
		<li><code>src/broken.test.ts</code></li>
		<li><code>src/some.test.ts &gt; a group &gt; fails</code></li>
		</ul>

		### Slowest tests

		The whole run took 0.7 s.

		<table>
		<tr><th>Seconds</th><th>Test</th></tr>
		<tr><td>0.3</td><td><code>src/some.test.ts &gt; a group &gt; slow</code></td></tr>
		<tr><td>0.2</td><td><code>src/some.test.ts &gt; bad ::error::x # \`&lt;/code&gt;&lt;img src=x&gt;|%0A::error::y</code></td></tr>
		<tr><td>0.1</td><td><code>src/some.test.ts &gt; a group &gt; fails</code></td></tr>
		<tr><td>0.0</td><td><code>src/some.test.ts &gt; quick</code></td></tr>
		<tr><td>0.0</td><td><code>src/broken.test.ts</code></td></tr>
		</table>
		",
		}
	`);
});

test("Playwright: a test in a group is found", () => {
	expect(run("playwright", sample("playwright.json"))).toMatchInlineSnapshot(`
		{
		  "log": "Wrote the summary of 4 tests.
		",
		  "summary": "A step before it
		### Failed: 1

		<ul>
		<li><code>some.e2e.ts &gt; a group &gt; fails</code></li>
		</ul>

		### Slowest tests

		The whole run took 0.8 s.

		<table>
		<tr><th>Seconds</th><th>Test</th></tr>
		<tr><td>0.3</td><td><code>some.e2e.ts &gt; a group &gt; slow</code></td></tr>
		<tr><td>0.2</td><td><code>some.e2e.ts &gt; bad ::error::x # \`&lt;/code&gt;&lt;img src=x&gt;|%0A::error::y</code></td></tr>
		<tr><td>0.1</td><td><code>some.e2e.ts &gt; a group &gt; fails</code></td></tr>
		<tr><td>0.0</td><td><code>some.e2e.ts &gt; quick</code></td></tr>
		</table>
		",
		}
	`);
});

test("a run without a report writes no summary, and the log has the path", () => {
	const path = join(dir, "missing.xml");
	expect(run("nextest", path)).toEqual({
		log: `Found no report at ${path}\n`,
		summary: "A step before it\n",
	});
});

test("a run where every test fails lists 15 slowest and 100 failed, each name cut and plain", () => {
	const name = `\u202e${"n".repeat(1000)}`;
	const cases = Array.from(
		{ length: 120 },
		(_, seconds) =>
			`<testcase name="${name}" classname="c" time="${seconds}"><failure/></testcase>`,
	);
	const path = join(dir, "junit.xml");
	writeFileSync(path, `<testsuites time="9">${cases.join("")}</testsuites>`);
	const { log, summary } = run("nextest", path);
	expect(log).toBe("Wrote the summary of 120 tests.\n");
	expect(summary).toContain("### Failed: 120\n");
	expect(summary).toContain("<li>and 20 more</li>");
	expect(summary.match(/<li><code>/g)).toHaveLength(100);
	expect(
		Array.from(summary.matchAll(/<tr><td>([\d.]+)/g), ([, s]) => Number(s)),
	).toEqual(Array.from({ length: 15 }, (_, place) => 119 - place));
	expect(summary).not.toContain("n".repeat(300));
	expect(summary).not.toContain("\u202e");
});
