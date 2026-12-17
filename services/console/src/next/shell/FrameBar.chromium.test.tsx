// The auth pages' sheet, which the frame's bar draws with.
import "../auth/page.css";
import { render } from "solid-js/web";
import { afterEach, expect, test } from "vitest";
import { page } from "vitest/browser";
import Frame from "../auth/Frame";
import { shownText } from "../ui/testing";
import FrameBar from "./FrameBar";

const html = document.documentElement;
const disposers: (() => void)[] = [];

const mount = (view: () => unknown) => {
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	disposers.push(render(view as () => Element, root));
	return root;
};

/** Every control in the bar a reader can reach, by its name. */
const controls = (root: HTMLElement) =>
	[...root.querySelectorAll<HTMLElement>(".bar a, .bar button")]
		.filter((control) => control.checkVisibility())
		.map((control) => control.getAttribute("aria-label") ?? shownText(control));

afterEach(() => {
	for (const dispose of disposers.splice(0)) {
		dispose();
	}
	document.body.replaceChildren();
	html.removeAttribute("data-theme");
	html.removeAttribute("data-reader");
	localStorage.clear();
});

// Kills a frame that offers a way off the sign-in page, a site link, GitHub,
// Sign in, Feedback, or an avatar, and a wordmark with no name.
test.each([
	[1280, "wide"],
	[390, "narrow"],
])(
	"at %i px (%s) the frame's bar holds the wordmark and the theme toggle alone",
	async (width) => {
		await page.viewport(width, 800);
		html.setAttribute("data-reader", "");
		const root = mount(() => <FrameBar />);

		expect(controls(root)).toEqual(["Switch between light and dark"]);
		expect(root.querySelector(".brand a, a.brand")).toBeNull();
		const wordmark = page.getByRole("img", { name: "Bencher" });
		await expect.element(wordmark).toBeVisible();
	},
);

// Kills an auth page drawn with a bar other than the public bar's frame.
test("the auth frame draws the frame's bar over its card", async () => {
	await page.viewport(1280, 800);
	const root = mount(() => (
		<Frame>
			<h1>Sign in to Bencher</h1>
		</Frame>
	));
	const bare = mount(() => <FrameBar />);

	expect(root.querySelector("header")?.outerHTML).toBe(
		bare.querySelector("header")?.outerHTML,
	);
	expect(root.querySelector(".au-card h1")?.textContent).toBe(
		"Sign in to Bencher",
	);
});
