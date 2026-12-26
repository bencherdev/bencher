import { readdirSync, statSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { drawable } from "../explore/request";
import { decodeQuery, encodeQuery } from "../query/query";
import document from "./document.json";
import { DOCUMENT } from "./document";
import { PROJECTS } from "./projects";

const PICTURES = new URL("./pictures/", import.meta.url);

/** The most days that a signed out reader of a public plot sees. */
const MAX_DAYS = 92;

describe("the list", () => {
	// Kills a query that the public plot reads as another: a ninth benchmark, an
	// old name, or a misspelled one, which it drops. Also kills a fixed date,
	// after which the plot empties, a window past what a visitor sees, a plot
	// that gains a line with a new metric, and an x axis that is not time.
	test.each(PROJECTS.map(({ slug, query }) => [slug, query]))(
		"the plot of %s opens as written, over the newest days",
		(_, query) => {
			const decoded = decodeQuery(query);
			const { window, metrics, xAxis, yScale } = decoded;
			expect(encodeQuery(decoded)).toBe(query);
			expect(drawable(decoded)).toBe(true);
			expect(window).toEqual({ seconds: expect.any(Number) });
			expect("seconds" in window && window.seconds).toBeLessThanOrEqual(
				MAX_DAYS * 86_400,
			);
			expect(metrics).not.toEqual([]);
			expect({ xAxis, yScale }).toEqual({ xAxis: "date", yScale: "auto" });
		},
	);

	// Kills a project listed twice, a card with no picture, a picture that a
	// project left behind, and one as heavy as the file GitHub serves.
	test("lists each project once, with its small picture", () => {
		const slugs = PROJECTS.map(({ slug }) => slug);
		expect(new Set(slugs).size).toBe(slugs.length);
		const pictures = readdirSync(PICTURES);
		expect(PROJECTS.map(({ picture }) => picture.file).sort()).toEqual(
			pictures.sort(),
		);
		expect(
			pictures.filter(
				(file) => statSync(new URL(file, PICTURES)).size > 10_000,
			),
		).toEqual([]);
	});

	// Kills a change to the list with no refresh after it: a project with no
	// card, a card of a project that left, and a card whose plot is an old one.
	test("the document in the repository is of this list", () => {
		expect(
			DOCUMENT.parse(document).projects.map(({ slug, plot }) => ({
				slug,
				title: plot.title,
				query: plot.query,
			})),
		).toEqual(
			PROJECTS.map(({ slug, title, query }) => ({ slug, title, query })),
		);
	});
});
