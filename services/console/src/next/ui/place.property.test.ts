import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { onScreen } from "@bencherdev/ui/place";
import { expect, test } from "vitest";

// A browser lays out in 64ths of a pixel, which a double holds exactly.
const pixels = (minValue: number, maxValue: number) =>
	gs
		.integers({ minValue: minValue * 64, maxValue: maxValue * 64 })
		.map((parts) => parts / 64);

const boxes = gs.tuples(
	pixels(-3_000, 3_000),
	pixels(0, 700),
	pixels(1, 3_000),
);

// Kills a box with a part past an edge that the screen has room for, one wider
// than the screen that leaves some of it empty, and one moved with no need.
test("property_a_box_is_wholly_on_the_screen_or_as_wide_as_it", () =>
	new hegel.Hegel((tc) => {
		const [at, size, screen] = tc.draw(boxes, "at, size, screen");
		const start = onScreen(at, size, screen);
		if (size >= screen) {
			expect(start).toBe(0);
		} else {
			expect(start).toBeGreaterThanOrEqual(0);
			expect(start + size).toBeLessThanOrEqual(screen);
		}
		if (at >= 8 && at + size <= screen - 8) {
			expect(start).toBe(at);
		}
	})
		// Explore's Share on a phone, past the left edge.
		.example([-109, 200, 390])
		.example([382, 200, 390])
		// At each end of the room it moves in, and as long as that room.
		.example([8, 100, 390])
		.example([282, 100, 390])
		.example([8, 374, 390])
		// As wide as the screen, and wider.
		.example([40, 390, 390])
		.example([40, 391, 390])
		.runSync());
