import { glob } from "astro/loaders";
import { z } from "astro/zod";
import { defineCollection } from "astro:content";

const MDX = "*.mdx";
const I18N_MDX = `**/${MDX}`;
const CONTENT = "./src/content";

const pageSchema = z.object({
	title: z.string(),
	description: z.string(),
	heading: z.string(),
	published: z.string().optional(),
	modified: z.string().optional(),
	sortOrder: z.number(),
	draft: z.boolean().optional(),
	canonicalize: z.boolean().optional(),
});

const legal = defineCollection({
	loader: glob({ pattern: MDX, base: `${CONTENT}/legal` }),
	schema: pageSchema,
});

const i18n_collection = (collection: string) =>
	defineCollection({
		loader: glob({ pattern: I18N_MDX, base: `${CONTENT}/${collection}` }),
		schema: pageSchema,
	});

const docs = (section: string) => i18n_collection(`docs-${section}`);

// One written page for each group of the API reference, in each locale: its
// title and its intro, which the generated operations follow.
const docs_api = defineCollection({
	loader: glob({ pattern: I18N_MDX, base: `${CONTENT}/docs-api` }),
	schema: z.object({
		title: z.string(),
		description: z.string(),
		modified: z.string(),
	}),
});

// One written page for each benchmark harness, in each locale: its Install
// and Run part, and what its generated parts need.
const docs_harnesses = defineCollection({
	loader: glob({ pattern: I18N_MDX, base: `${CONTENT}/docs-harnesses` }),
	schema: z.object({
		description: z.string(),
		modified: z.string(),
		/** The command that runs the benchmarks. */
		command: z.string(),
		/** A file the harness writes for its adapter, which `bencher run` reads with `--file`. */
		file: z.string().optional(),
		/** GitHub Actions steps, as YAML list items, that install the harness. */
		setup: z.string().optional(),
		/** The learn post about the harness. */
		learn: z.string().optional(),
	}),
});

/** How each harness's output reads: a part of its page, after its measures. */
const docs_harness_reads = defineCollection({
	loader: glob({ pattern: I18N_MDX, base: `${CONTENT}/docs-harness-reads` }),
	schema: z.object({}),
});

enum Lang {
	Cpp = "cpp",
	Python = "python",
	Rust = "rust",
}

const benchmarking = (lang: Lang) => learn("benchmarking", lang);

const learn = (section: string, lang: Lang) =>
	i18n_collection(`${section}-${lang}`);

export const collections = {
	// legal
	legal: legal,
	// docs
	docs_start: docs("start"),
	docs_guides: docs("guides"),
	docs_concepts: docs("concepts"),
	docs_reference: docs("reference"),
	docs_agents: docs("agents"),
	docs_harnesses: docs_harnesses,
	docs_harness_reads: docs_harness_reads,
	// api
	docs_api: docs_api,
	// learn
	benchmarking_cpp: benchmarking(Lang.Cpp),
	benchmarking_python: benchmarking(Lang.Python),
	benchmarking_rust: benchmarking(Lang.Rust),
	case_study: i18n_collection("case-study"),
	engineering: i18n_collection("engineering"),
	learn_talks: i18n_collection("learn-talks"),
	// onboard
	onboard: i18n_collection("onboard"),
};

export const keywords = ["Continuous Benchmarking"];
