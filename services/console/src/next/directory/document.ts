import { z } from "zod";
import { SLOTS } from "../plot/series";
import { PROJECTS, type Project } from "./projects";

/** The most points that a line keeps. */
export const MAX_POINTS = 90;

/** When a run started, in seconds, and its value. */
const POINT = z.tuple([z.int(), z.number()]);

export const READ = z.object({
	slug: z.string(),
	stars: z.int().nonnegative(),
	description: z.string(),
	language: z.string(),
	topics: z.array(z.string()),
	runs: z.int().positive(),
	/** When it last ran, in seconds, up to the last that a `Date` holds. */
	lastRun: z.int().positive().max(8.64e12),
	/** With the title and the query that its lines were read by, so a card never draws one plot and links to another. */
	plot: z.object({
		title: z.string(),
		query: z.string(),
		lines: z
			.array(
				z.object({
					name: z.string(),
					/** Its color on the public plot, `--color-data-categorical-1` to `-8`. */
					slot: z.int().min(1).max(SLOTS),
					points: z.array(POINT).min(1).max(MAX_POINTS),
				}),
			)
			.min(1),
	}),
});

/** What a refresh reads for the page. */
export const DOCUMENT = z.object({ projects: z.array(READ).min(1) });

/** Where Workers KV holds it. */
export const DOCUMENT_KEY = "document";

export type Point = z.infer<typeof POINT>;
export type Read = z.infer<typeof READ>;
export type ExploreDocument = z.infer<typeof DOCUMENT>;

/** The document in a file's text, or none where there is no file or it holds no such document. */
export const readDocument = (
	text: string | undefined,
): ExploreDocument | undefined => {
	try {
		return DOCUMENT.parse(JSON.parse(text ?? ""));
	} catch {
		return undefined;
	}
};

/** A project on the page: what the list says, and what the last refresh read. */
export type Entry = Project & Read;

/** The listed projects that a refresh has read, the most stars first. */
export const entriesOf = ({ projects }: ExploreDocument): Entry[] => {
	const read = new Map(projects.map((project) => [project.slug, project]));
	return PROJECTS.flatMap((project) => {
		const found = read.get(project.slug);
		return found ? [{ ...project, ...found }] : [];
	}).sort((a, b) => b.stars - a.stars);
};
