import type { PlotChangepoints } from "../plot/Plot";
import { changepointPath } from "./paths";

/** What a plot's readout links a changepoint to: its page, except on that page. */
export const changepointLinks = (
	slug: () => string,
	page?: string,
): PlotChangepoints => ({
	href: (uuid) => (uuid === page ? undefined : changepointPath(slug(), uuid)),
});
