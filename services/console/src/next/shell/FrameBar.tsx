import ThemeToggle from "@bencherdev/ui/ThemeToggle";
import { THEME_KEY } from "../theme";

/**
 * The public bar emptied to its wordmark and theme toggle, for the auth
 * pages' frame, which loads none of the public bar's other controls.
 */
const FrameBar = () => (
	<header class="shell">
		<div class="bar">
			<span class="brand">
				<img src="/wordmark-dark.svg" alt="Bencher" />
				<img src="/wordmark-light.svg" alt="Bencher" />
			</span>
			<span class="spacer" />
			<ThemeToggle storageKey={THEME_KEY} />
		</div>
	</header>
);

export default FrameBar;
