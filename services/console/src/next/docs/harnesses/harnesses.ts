import HARNESSES from "../../../../../../lib/bencher_adapter/harnesses.json";
import { type Language, defaultLang } from "../../../i18n/ui";
import { langPath } from "../../../i18n/utils";
import { isExact, recommendedBoundary } from "../../thresholds/boundary";

/** A measure a harness's adapter writes. */
export interface HarnessMeasure {
	slug: string;
	name: string;
	units: string;
	/** The better direction, or none where neither side is plainly better. */
	better: "lower" | "higher" | null;
	metrics: string[];
}

/** A benchmark harness, as the adapter registry describes it. */
export interface Harness {
	name: string;
	adapter: string;
	family: string;
	family_name: string;
	language: string | null;
	/** The `bencher run` flag that stands for the adapter, as `--build-time`. */
	flag: string | null;
	/** The BMF versions the adapter reads results at. */
	bmf_versions: number[];
	user_defined_measures: boolean;
	measures: HarnessMeasure[];
	/** The measure and metric to threshold first. */
	threshold: { measure: string; metric: string };
}

/** A run of the index and the sidebar: the custom harnesses, a language, or a domain. */
export interface HarnessGroup {
	family: string;
	name: string;
	harnesses: Harness[];
}

/** The families that are domains, not languages, in the order the index lists them. */
const DOMAINS = ["http", "grpc", "network", "storage", "web"];
const CUSTOM = "custom";

const ALL = HARNESSES as Harness[];

const slugOf = (text: string) =>
	text
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-|-$/g, "");

/** A group's segment in its harnesses' paths, and its heading's id on the index. */
export const groupSlug = (family: string) => family.replaceAll("_", "-");

/** A harness's segment under its group, from its name alone. */
export const harnessSlug = (harness: Pick<Harness, "name">) =>
	slugOf(harness.name);

/** Where a harness's page sits under the index: its group and its slug, as `rust/criterion`. */
export const harnessPath = (harness: Pick<Harness, "name" | "family">) =>
	`${groupSlug(harness.family)}/${harnessSlug(harness)}`;

const rank = (family: string, name: string) =>
	family === CUSTOM
		? [0, ""]
		: DOMAINS.includes(family)
			? [2, String(DOMAINS.indexOf(family)).padStart(2, "0")]
			: [1, name.toLowerCase()];

/** The harnesses by group: custom first, then the languages A to Z, then the domains. */
export const harnessGroups = (): HarnessGroup[] => {
	const groups: HarnessGroup[] = [];
	for (const harness of ALL) {
		const group = groups.find((each) => each.family === harness.family);
		if (group) {
			group.harnesses.push(harness);
		} else {
			groups.push({
				family: harness.family,
				name: harness.family_name,
				harnesses: [harness],
			});
		}
	}
	return groups.sort((a, b) => {
		const [ra, ka] = rank(a.family, a.name);
		const [rb, kb] = rank(b.family, b.name);
		return ra === rb
			? String(ka).localeCompare(String(kb))
			: Number(ra) - Number(rb);
	});
};

/** Every harness in the sidebar's order, which Keep Going follows. */
export const orderedHarnesses = (): Harness[] =>
	harnessGroups().flatMap((group) => group.harnesses);

/** The harnesses' own index, in a locale. */
export const harnessesHref = (lang: Language = defaultLang) =>
	`/${langPath(lang)}docs/harnesses/`;

/** A group's heading on the index, in a locale. */
export const groupHref = (family: string, lang: Language = defaultLang) =>
	`${harnessesHref(lang)}#${groupSlug(family)}`;

/** A harness's page, in a locale. */
export const harnessHref = (
	harness: Pick<Harness, "name" | "family">,
	lang: Language = defaultLang,
) => `${harnessesHref(lang)}${harnessPath(harness)}/`;

/** How a harness is named to `bencher run`: its flag, or its adapter. */
export const adapterArgs = (harness: Pick<Harness, "adapter" | "flag">) =>
	harness.flag ? [harness.flag] : ["--adapter", harness.adapter];

/** How far the metric to threshold first may move on a shared runner or the reader's own computer. */
export const harnessBoundary = (harness: Harness) =>
	recommendedBoundary({
		adapter: harness.adapter,
		measure: harness.threshold.measure,
	});

/** The boundary's flag on the side where the harness's first measure gets worse. */
const boundaryFlag = (harness: Harness) =>
	harness.measures.find((each) => each.slug === harness.threshold.measure)
		?.better === "higher"
		? "--threshold-lower-boundary"
		: "--threshold-upper-boundary";

/**
 * The `bencher run` flags that threshold the harness's first measure and
 * metric against the newest value alone, by as much as a shared runner or the
 * reader's own computer needs, so that an older change does not stay in the
 * comparison. With a start point, that value is the base branch's only if the
 * run also resets to it. Unlike a test on the values' spread, a percentage still
 * has a limit after a history of equal ones, as a file's size has.
 */
export const thresholdArgs = (harness: Harness) => [
	["--threshold-measure", harness.threshold.measure],
	["--threshold-metric", harness.threshold.metric],
	["--threshold-test", "percentage"],
	["--threshold-max-sample-size", "1"],
	[boundaryFlag(harness), harnessBoundary(harness)],
];

/**
 * The `bencher run` flags that put a changepoint model on the base branch, for
 * the same metric. Its boundary is the same on every machine, since its
 * significance takes the noise into account.
 */
export const changepointArgs = (harness: Harness) => [
	["--threshold-measure", harness.threshold.measure],
	["--threshold-metric", harness.threshold.metric],
	["--threshold-test", "changepoint"],
	["--threshold-max-sample-size", "64"],
	[boundaryFlag(harness), "0.05"],
	["--threshold-significance", "0.001"],
];

/** Whether the metric to threshold first is the same on every machine. */
export const exactHarness = (harness: Harness) =>
	isExact({ adapter: harness.adapter, measure: harness.threshold.measure });

/** Every English string a harness page shows from the registry, which each locale translates. */
export const harnessStrings = (): Set<string> => {
	const strings = new Set<string>();
	for (const harness of ALL) {
		strings.add(harness.family_name);
		for (const measure of harness.measures) {
			strings.add(measure.name);
			strings.add(measure.units);
		}
	}
	return strings;
};
