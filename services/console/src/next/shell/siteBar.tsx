import { render } from "solid-js/web";
import { handOff } from "../handoff";
import { READER_KEY, readReader } from "../reader";
import PublicBar from "./PublicBar";
import { isSite } from "./site";

/**
 * Draws the public bar over its first paint. A sign in or out in another tab
 * marks the reader again, which shows their controls or Sign in and Sign up.
 */
const boot = (mount: HTMLElement) => {
	const { current, docs, search } = mount.dataset;
	// Reading `localStorage` itself throws where storage is blocked.
	const signedIn = () => {
		try {
			return readReader(localStorage) !== undefined;
		} catch {
			return false;
		}
	};
	const mark = () =>
		document.documentElement.toggleAttribute("data-reader", signedIn());
	mark();
	window.addEventListener("storage", (event) => {
		if (event.key === READER_KEY || event.key === null) {
			mark();
		}
	});
	handOff(mount, () =>
		render(
			() => (
				<PublicBar
					current={isSite(current) ? current : undefined}
					docs={docs}
					search={search}
				/>
			),
			mount,
		),
	);
};

const mount = document.getElementById("public-bar");
if (mount) {
	boot(mount);
}
