// The console page's own styles, so a scan reads the contrast a reader sees.
import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../explore/explore.css";
import "../reports/reports.css";
import "../plot/plot.css";
import "../report/report.css";
import "../thresholds/thresholds.css";
import "../dimensions/dimensions.css";
import "../alerts/alerts.css";
import "../plots/plots.css";
import "../public/public.css";
import "../feedback/feedback.css";
import "../switcher/switcher.css";
import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";

export { DESKTOP, PHONE, axeInBothThemes } from "./scan";

const transitions = () =>
	document
		.getAnimations()
		.filter((animation) => animation instanceof CSSTransition);

/**
 * Put the page in `theme`, at the end of each transition that the theme starts.
 * Before that, a layout is still the one of the theme before. The end of one
 * transition can start another, such as a height in `em` after a font size.
 */
export const setTheme = (theme: "light" | "dark") => {
	document.documentElement.setAttribute(THEME_ATTRIBUTE, theme);
	for (let found = transitions(); found.length > 0; found = transitions()) {
		for (const transition of found) {
			transition.finish();
		}
	}
};
