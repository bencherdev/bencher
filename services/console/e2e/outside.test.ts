import { expect, test } from "vitest";
import { unchecked } from "./outside";

const HASH = 'integrity="sha384-0a" crossorigin="anonymous"';

test("a script or a stylesheet of another origin without its hash is found", () => {
	for (const tag of [
		'<script src="https://cdn.example/a.js">',
		'<script defer src="//cdn.example/a.js">',
		'<link rel="stylesheet" href="https://cdn.example/a.css">',
		'<link rel="alternate stylesheet" href="https://cdn.example/a.css">',
		'<link rel="preload" href="https://cdn.example/a.css" as="style">',
		'<link as="script" rel="preload" href="https://cdn.example/a.js">',
		'<link rel="modulepreload" href="https://cdn.example/a.js">',
		// The browser refuses this one.
		'<script src="https://cdn.example/a.js" integrity="sha384-0a">',
		'<script src="https://cdn.example/a.js" crossorigin="anonymous">',
		'<script src="https://cdn.example/a.js" integrity="" crossorigin="anonymous">',
		// Other ways to write a tag
		"<script src='https://cdn.example/a.js'>",
		"<script src=https://cdn.example/a.js>",
		'<SCRIPT SRC = "https://cdn.example/a.js">',
		"<link rel=stylesheet href=https://cdn.example/a.css>",
		"<link rel='preload' as='style' href='https://cdn.example/a.css'>",
		'<link rel="Stylesheet" onload="() => 1" href="https://cdn.example/a.css">',
		// Google Analytics is the exception, and not its host.
		'<script src="https://www.googletagmanager.com/gtm.js?id=GTM-1">',
	]) {
		expect(unchecked(`<head>${tag}</head>`), tag).toEqual([tag]);
	}
});

test("a file of the site, one with its hash, and one that is no code pass", () => {
	for (const tag of [
		`<script defer src="https://cdn.example/a.js" ${HASH}>`,
		`<link rel="stylesheet" href="https://cdn.example/a.css" ${HASH}>`,
		`<link rel="preload" href="https://cdn.example/a.css" as="style" ${HASH}>`,
		'<script src="/_astro/a.js">',
		'<script src="https://bencher.dev/_astro/a.js">',
		"<script>",
		'<link rel="stylesheet" href="/_astro/a.css">',
		"<script src='https://cdn.example/a.js' integrity='sha384-0a' crossorigin>",
		'<link rel="canonical" href="https://a.example/">',
		'<link rel="icon" href="https://a.example/a.png">',
		'<script async src="https://www.googletagmanager.com/gtag/js?id=G-1">',
	]) {
		expect(unchecked(`<head>${tag}</head>`), tag).toEqual([]);
	}
});
