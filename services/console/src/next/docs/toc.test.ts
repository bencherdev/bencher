import { describe, expect, test } from "vitest";
import { htmlText, tocOf } from "./toc";

describe("tocOf", () => {
	// Kills a table of contents that lists a heading with no id, keeps a
	// heading's own link or its markup in the text, or misses a third level.
	test("lists each second- and third-level heading with an id, in order", () => {
		const html = [
			'<h1 id="title">Title</h1>',
			'<h2 id="multiple-thresholds">Multiple Thresholds<a class="anchor" aria-label="Link to this section" href="#multiple-thresholds"><svg></svg></a></h2>',
			"<p>Prose.</p>",
			'<h2 id="--threshold-measure-measure"><code>--threshold-measure &lt;MEASURE&gt;</code></h2>',
			'<h3 id="suppressing">Suppressing &amp; Alerts</h3>',
			"<h2>No id</h2>",
			'<h4 id="deep">Too deep</h4>',
		].join("\n");
		expect(tocOf(html)).toEqual([
			{ id: "multiple-thresholds", text: "Multiple Thresholds", depth: 2 },
			{
				id: "--threshold-measure-measure",
				text: "--threshold-measure <MEASURE>",
				depth: 2,
			},
			{ id: "suppressing", text: "Suppressing & Alerts", depth: 3 },
		]);
	});

	// Kills a heading id in single quotes that the list drops.
	test("reads an id in single quotes", () => {
		expect(tocOf("<h2 class='x' id='one'>One</h2>")).toEqual([
			{ id: "one", text: "One", depth: 2 },
		]);
	});
});

describe("htmlText", () => {
	// Kills a word joiner or a numeric entity left in a heading's text.
	test("drops word joiners and reads numeric entities", () => {
		expect(htmlText("<code>-&#8288;-file</code> &#x26; more")).toBe(
			"--file & more",
		);
	});
});
