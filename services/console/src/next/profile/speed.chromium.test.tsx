import "@bencherdev/ui/styles.css";
import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, test } from "vitest";
import { page } from "vitest/browser";
import { budget } from "../budget";
import CEILINGS from "./ceilings.json";
import type { Flame } from "./flame";
import { pathOf } from "./path";
import ProfileGraph from "./ProfileGraph";
import { flameOf, randomOf } from "./testing";

// Speed ratchets, as the plot's are: the median of several runs stays under its ceiling scaled by `budget`, and a ceiling only moves down.

const RUNS = 9;

let dispose: (() => void) | undefined;

beforeEach(async () => {
	await page.viewport(1440, 900);
	document.documentElement.setAttribute(THEME_ATTRIBUTE, "dark");
});

afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
});

/** A comparison of two programs of over 100,000 frames, as wide and as deep as large ones are. */
const large = (): Flame => {
	const random = randomOf(5);
	const stacks = () =>
		Object.fromEntries(
			Array.from({ length: 12_000 }, () => {
				const depth = 10 + Math.floor(random() * 50);
				const path = Array.from(
					{ length: depth },
					(_, level) =>
						`crate::module_${level}::function_${Math.floor(random() ** 6 * 40)}`,
				);
				return [path.join(";"), 1 + Math.floor(random() ** 8 * 400)];
			}),
		);
	return flameOf(stacks(), stacks());
};
const FLAME = large();

const median = (values: number[]) => {
	const sorted = [...values].sort((a, b) => a - b);
	return sorted[Math.floor(sorted.length / 2)] ?? Number.NaN;
};

/** Lays the page out and rasterizes the canvas, so a run counts the main thread's whole share of a frame. */
const land = (root: HTMLElement) => {
	root.getBoundingClientRect();
	root.querySelector("canvas")?.getContext("2d")?.getImageData(0, 0, 1, 1);
};

const mount = () => {
	const root = document.createElement("div");
	document.body.append(root);
	const [zoom, setZoom] = createSignal<string>();
	dispose = render(
		() => (
			<ProfileGraph
				opened={{ flame: FLAME }}
				compared
				zoom={zoom()}
				onZoomChange={setZoom}
				view="time"
				onViewChange={() => {}}
			/>
		),
		root,
	);
	return { root, setZoom };
};

const expectUnder = (name: string, runs: number[], ceiling: number) => {
	const value = median(runs);
	const limit = budget(ceiling);
	console.info(
		`speed ${name}: median ${value.toFixed(2)} ms over ${runs.length} runs, budget ${limit.toFixed(2)} ms`,
	);
	expect(value).toBeLessThan(limit);
};

test("mounts and draws 100,000 frames", () => {
	expect(FLAME.parent.length).toBeGreaterThan(100_000);
	const runs: number[] = [];
	for (let run = 0; run < RUNS; run++) {
		const start = performance.now();
		const { root } = mount();
		land(root);
		runs.push(performance.now() - start);
		dispose?.();
		root.remove();
	}
	expectUnder("mount", runs, CEILINGS.mount_100k_frames_ms);
});

test("reads the frame under one pointer move", () => {
	const { root } = mount();
	land(root);
	const canvas = root.querySelector("canvas") as HTMLCanvasElement;
	const box = canvas.getBoundingClientRect();
	const runs: number[] = [];
	const shown = new Set<string>();
	for (let run = 0; run < RUNS * 3; run++) {
		const event = new PointerEvent("pointermove", {
			clientX: box.left + box.width * (0.02 + run / 60),
			clientY: box.top + ((run % 6) + 1) * 22 + 11,
			pointerType: "mouse",
			bubbles: true,
		});
		const start = performance.now();
		canvas.dispatchEvent(event);
		land(root);
		runs.push(performance.now() - start);
		shown.add(page.getByRole("status").element().textContent ?? "");
	}
	expect(shown.size).toBeGreaterThan(RUNS);
	expectUnder("hover", runs, CEILINGS.hover_ms);
});

test("zooms into a frame and out again", () => {
	const { root, setZoom } = mount();
	land(root);
	const paths = [1, 2, 3, 4].map((node) => pathOf(FLAME, node));
	const runs: number[] = [];
	for (let run = 0; run < RUNS * 2; run++) {
		const start = performance.now();
		setZoom(run % 2 === 0 ? paths[run % paths.length] : undefined);
		land(root);
		runs.push(performance.now() - start);
	}
	expectUnder("zoom", runs, CEILINGS.zoom_ms);
});
