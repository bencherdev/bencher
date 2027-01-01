import { describe, expect, test } from "vitest";
import { changeOf, isClear, type View } from "./changes";
import { type Flame, fold, type Side } from "./flame";
import { holdsChange, layoutOf } from "./layout";
import { LIMITS } from "./limits";
import type { Profile } from "./pprof";
import { flameOf, nodeAt, PERIOD, profileOf, randomOf } from "./testing";

const VIEWS: View[] = ["time", "share"];

type Program = Readonly<Record<string, number>>;

/** A program of 400 stacks, each with its true time in samples: a few hot, most cold, as programs are. */
const programOf = (seed: number, samples: number): Program => {
	const random = randomOf(seed);
	const stacks = Array.from({ length: 400 }, () => {
		const depth = 3 + Math.floor(random() * 10);
		const path = Array.from(
			{ length: depth },
			(_, level) => `f${level}_${Math.floor(random() ** 2 * 6)}`,
		);
		return ["main", ...path].join(";");
	});
	const weights = stacks.map(() => (1 - random()) ** -1.2);
	const whole = weights.reduce((sum, weight) => sum + weight, 0);
	return Object.fromEntries(
		stacks.map((stack, row) => [
			stack,
			((weights[row] ?? 0) / whole) * samples,
		]),
	);
};

/** What a profiler counts in one run of the program: each stack's samples fall by chance about its true time. */
const runOf = (program: Program, random: () => number): Program =>
	Object.fromEntries(
		Object.entries(program).map(([stack, mean]) => [
			stack,
			poisson(mean, random),
		]),
	);

const poisson = (mean: number, random: () => number): number => {
	if (mean > 50) {
		const normal =
			Math.sqrt(-2 * Math.log(1 - random())) * Math.cos(2 * Math.PI * random());
		return Math.max(0, Math.round(mean + Math.sqrt(mean) * normal));
	}
	// Of all runs, a share `at` count this many or fewer.
	const at = random();
	let [count, chance] = [0, Math.exp(-mean)];
	for (let sum = chance; sum <= at; sum += chance) {
		count++;
		chance *= mean / count;
	}
	return count;
};

const RUNS = 100;

const programs = Array.from({ length: 10 }, (_, seed) =>
	programOf(seed + 1, 40_000),
);
const programIn = (run: number) => programs[run % programs.length] as Program;

/** One run, as a profiler that samples `slower` times more rarely sees it. */
const profiled = (
	program: Program,
	random: () => number,
	slower = 1,
): Profile =>
	profileOf(runOf(scaled(program, 1 / slower), random), {
		period: slower * PERIOD,
	});

const scaled = (program: Program, by: number): Program =>
	Object.fromEntries(
		Object.entries(program).map(([stack, mean]) => [stack, mean * by]),
	);

/** The graphs of pairs of runs. */
const graphsOf = (
	pair: (run: number, random: () => number) => [Profile, Profile],
): Flame[] =>
	Array.from({ length: RUNS }, (_, run) =>
		fold(...pair(run, randomOf(100 + run)), LIMITS),
	);

const isColored = (flame: Flame, node: number, view: View): boolean =>
	changeOf(flame, node, view) !== "same";

const falseAlarms = (graphs: readonly Flame[], view: View): number =>
	graphs.filter((flame) =>
		flame.parent.some((_, node) => isColored(flame, node, view)),
	).length / RUNS;

// The truth is that nothing changed, so every colored frame is a false alarm.
describe("the noise of two runs of one program colors no frame at all in 19 of 20 graphs", () => {
	const enough = (graphs: readonly Flame[]) => {
		const frames = graphs.reduce((sum, { parent }) => sum + parent.length, 0);
		expect(frames / RUNS).toBeGreaterThan(1_500);
	};

	test("by share and by time, as long and sampled as often", () => {
		const graphs = graphsOf((run, random) => [
			profiled(programIn(run), random),
			profiled(programIn(run), random),
		]);
		enough(graphs);
		for (const view of VIEWS) {
			expect.soft(falseAlarms(graphs, view), view).toBeLessThanOrEqual(0.05);
		}
	});

	test("by share, 10 times as long", () => {
		const graphs = graphsOf((run, random) => [
			profiled(programIn(run), random),
			profiled(scaled(programIn(run), 1 / 10), random),
		]);
		enough(graphs);
		expect(falseAlarms(graphs, "share")).toBeLessThanOrEqual(0.05);
	});

	test("by time, sampled 10 times as often", () => {
		const graphs = graphsOf((run, random) => [
			profiled(programIn(run), random),
			profiled(programIn(run), random, 10),
		]);
		expect(falseAlarms(graphs, "time")).toBeLessThanOrEqual(0.05);
	});

	// Few waits hold most of the time, so a count of them says little of its noise.
	test("by share and by time, of waits a thousand times apart", () => {
		const waits = (program: Program, random: () => number): Profile => {
			const short = runOf(program, random);
			const long = runOf(scaled(program, 1 / 1_000), random);
			return profileOf(short, {
				types: [
					{ type: "contentions", unit: "count" },
					{ type: "delay", unit: "nanoseconds" },
				],
				values: Float64Array.from(
					Object.keys(program).flatMap((stack) => {
						const [few = 0, many = 0] = [long[stack], short[stack]];
						return [few + many, 1_000 * (1_000 * few + many)];
					}),
				),
			});
		};
		const graphs = graphsOf((run, random) => [
			waits(programIn(run), random),
			waits(programIn(run), random),
		]);
		for (const view of VIEWS) {
			expect.soft(falseAlarms(graphs, view), view).toBeLessThanOrEqual(0.05);
		}
	});
});

/** Frames under one caller, each of so many samples in truth. */
const EVEN = { frames: 5_000, samples: 40 };

/** A side of a graph of `EVEN`, as a run that counts by chance would fold: no run misses a frame, so the tree stays. */
const countedAgain = (side: Side, random: () => number): Side => {
	const time = new Float64Array(side.time.length);
	const squares = new Float64Array(time.length);
	const [root, caller] = [0, 1];
	for (let node = caller + 1; node < time.length; node++) {
		const by = poisson(EVEN.samples, random) / EVEN.samples;
		time[node] = by * (side.time[node] as number);
		squares[node] = by * (side.squares[node] as number);
		for (const above of [root, caller]) {
			(time[above] as number) += time[node] as number;
			(squares[above] as number) += squares[node] as number;
		}
	}
	return { ...side, time, squares };
};

// Each frame of a box is one more chance of a false mark.
test("the noise of two runs marks no box of many in 19 of 20 graphs, by share and by time", () => {
	const even = Object.fromEntries(
		Array.from({ length: EVEN.frames }, (_, row) => [
			`main;f${row}`,
			EVEN.samples,
		]),
	);
	const truth = flameOf(even);
	const graphs = Array.from({ length: RUNS }, (_, run): Flame => {
		const random = randomOf(100 + run);
		return {
			...truth,
			own: countedAgain(truth.own, random),
			base: countedAgain(truth.own, random),
		};
	});
	for (const view of VIEWS) {
		const marked = graphs.filter((flame) => {
			const [, , row] = layoutOf(flame, view, 0, 1_248);
			const [box] = row?.many ?? [];
			expect(box?.frames, view).toBe(EVEN.frames);
			return box && holdsChange(box);
		});
		expect.soft(marked.length / RUNS, view).toBeLessThanOrEqual(0.05);
	}
});

// A test that asks less of each of many is wrong more often, and one that asks more misses what is there.
test.each([10, 1_000, 100_000])(
	"any of %s frames together is as rarely wrong as one is",
	(frames) => {
		/** The most that is not clear yet. */
		const bar = (of: number) => {
			let [low, high] = [0, 1_000];
			while (high - low > 0.001) {
				const middle = (low + high) / 2;
				if (isClear(middle, of)) {
					high = middle;
				} else {
					low = middle;
				}
			}
			return low;
		};
		/** How often noise, a normal number squared, is past it, but for a factor. */
		const chance = (moved: number) => {
			const from = Math.sqrt(moved);
			let sum = 0;
			for (let at = from; at < from + 5; at += 0.001) {
				sum += Math.exp(-(at ** 2) / 2);
			}
			return sum;
		};
		const ratio = (frames * chance(bar(frames))) / chance(bar(1));
		expect(ratio).toBeLessThan(1.01);
		expect(ratio).toBeGreaterThan(0.5);
	},
);

// The truth is that `hot`, a twentieth of the time, takes a fifth longer.
describe("a true change of a fifth in a twentieth of the time is colored", () => {
	const hot = (run: number, samples: number) => ({
		...programIn(run),
		"main;hot": samples,
	});
	const found = (graphs: readonly Flame[], view: View) =>
		graphs.filter((flame) => isColored(flame, nodeAt(flame, "main;hot"), view))
			.length / RUNS;

	test("by share and by time", () => {
		const graphs = graphsOf((run, random) => [
			profiled(hot(run, 2_400), random),
			profiled(hot(run, 2_000), random),
		]);
		for (const view of VIEWS) {
			expect.soft(found(graphs, view), view).toBeGreaterThan(0.9);
		}
	});

	test("by a timer whose samples are not all of one length", () => {
		const uneven = (program: Program, random: () => number): Profile => {
			const run = Object.values(runOf(program, random));
			return profileOf(program, {
				values: Float64Array.from(
					run.flatMap((count) => [
						count,
						Math.round(count * PERIOD * (0.7 + 0.6 * random())),
					]),
				),
			});
		};
		const graphs = graphsOf((_, random) => [
			uneven({ "main;hot": 5_000, "main;other": 40_000 }, random),
			uneven({ "main;hot": 2_000, "main;other": 40_000 }, random),
		]);
		expect(found(graphs, "time")).toBeGreaterThan(0.9);
	});
});

describe("the change of a frame", () => {
	test("is more, less, or none that is clear", () => {
		const flame = flameOf(
			{ up: 200, down: 100, near: 105, added: 50, few: 4 },
			{ up: 100, down: 200, near: 100, removed: 50 },
		);
		const change = (name: string) =>
			changeOf(flame, nodeAt(flame, name), "time");
		expect(change("up")).toBe("more");
		expect(change("down")).toBe("less");
		expect(change("near")).toBe("same");
		expect(change("added")).toBe("more");
		expect(change("removed")).toBe("less");
		// Four samples can fall in one run by chance.
		expect(change("few")).toBe("same");
	});

	test("by share is none when everything takes twice as long", () => {
		const flame = flameOf({ a: 2_000, b: 600 }, { a: 1_000, b: 300 });
		const changes = (view: View) =>
			[0, 1, 2].map((node) => changeOf(flame, node, view));
		expect(changes("time")).toEqual(["more", "more", "more"]);
		expect(changes("share")).toEqual(["same", "same", "same"]);
	});

	// The frame's own samples are within their noise, and a tenth of the rest being left is not.
	test("by share is clear where only what is left outside the frame shows it", () => {
		const flame = flameOf(
			{ "main;most": 99_900, "main;rest": 100 },
			{ "main;most": 99_000, "main;rest": 1_000 },
		);
		const change = (path: string) =>
			changeOf(flame, nodeAt(flame, path), "share");
		expect(change("main;most")).toBe("more");
		expect(change("main;rest")).toBe("less");
		expect(change("main")).toBe("same");
	});

	// A tenth of the samples hold ten times the time each, and as much chance as a tenth of the samples has.
	test("weighs a slow profiler's samples by how few they are", () => {
		const own = profileOf({ a: 130 });
		const slow = (count: number) =>
			profileOf({ a: count }, { period: 10 * PERIOD });
		const change = (count: number) =>
			changeOf(fold(own, slow(count), LIMITS), 1, "time");
		expect(change(25)).toBe("same");
		expect(change(40)).toBe("less");
	});

	// By chance, a frame of 28 samples falls out of a base with a tenth of the samples once in 14 runs.
	test("is none where the base sampled too little to have seen the frame", () => {
		const share = flameOf({ rest: 39_972, a: 28 }, { rest: 4_000 });
		expect(changeOf(share, nodeAt(share, "a"), "share")).toBe("same");
		const slow = profileOf({ rest: 4_000 }, { period: 10 * PERIOD });
		const own = profileOf({ rest: 40_000, a: 28 });
		const time = fold(own, slow, LIMITS);
		expect(changeOf(time, nodeAt(time, "a"), "time")).toBe("same");
	});

	test("is none in a profile with no base", () => {
		expect(changeOf(flameOf({ a: 9 }), 1, "time")).toBe("same");
	});
});
