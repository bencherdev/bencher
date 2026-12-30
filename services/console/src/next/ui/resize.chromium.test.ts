import { watchSize } from "@bencherdev/ui/resize";
import { afterEach, expect, test } from "vitest";

afterEach(() => {
	document.body.replaceChildren();
});

// Kills a watcher that takes the place of another of the same element, and one
// that leaves, or leaves again, and takes the others along.
test("each watcher of an element hears of its size until it leaves", async () => {
	const box = document.createElement("div");
	document.body.append(box);
	const heard = new Map<string, number>();
	const watch = (name: string) =>
		watchSize(box, () => {
			heard.set(name, box.offsetWidth);
			return undefined;
		});
	const resize = async (width: number, names: string[]) => {
		heard.clear();
		box.style.width = `${width}px`;
		await expect
			.poll(() => [...heard])
			.toEqual(names.map((name) => [name, width]));
	};

	const leave = watch("menu");
	const leaveToo = watch("tooltip");
	await resize(200, ["menu", "tooltip"]);
	leave();
	await resize(300, ["tooltip"]);
	leaveToo();
	watch("another menu");
	leave();
	await resize(400, ["another menu"]);
});
