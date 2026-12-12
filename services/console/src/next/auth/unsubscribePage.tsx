import { render } from "solid-js/web";
import { takeUnsubscribe } from "../astro/unsubscribeReturn";
import { handOff } from "../handoff";
import Frame from "./Frame";
import Unsubscribe, { unsubscribeEffects } from "./Unsubscribe";

const mount = document.getElementById("auth");
if (mount) {
	// Another link opened in this tab changes only the fragment, which its first script must read.
	window.addEventListener("hashchange", () => location.reload());
	const token = takeUnsubscribe();
	const effects = unsubscribeEffects();
	handOff(mount, () =>
		render(
			() => (
				<Frame>
					<Unsubscribe token={token} effects={effects} />
				</Frame>
			),
			mount,
		),
	);
}
