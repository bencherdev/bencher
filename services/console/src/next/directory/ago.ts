/**
 * Turns the date of each card's last run into how long ago it was, in the
 * reader's days. The page inlines its source, so it reads nothing outside
 * itself.
 */
export const paintAgo = (doc: Document, now: number): void => {
	const ago = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
	const midnight = (time: number) => new Date(time).setHours(0, 0, 0, 0);
	for (const time of doc.querySelectorAll<HTMLTimeElement>(".dir-foot time")) {
		const run = Date.parse(time.getAttribute("datetime") ?? "");
		// Days are not all 24 hours long, and a clock can run behind.
		const days = Math.max(
			0,
			Math.round((midnight(now) - midnight(run)) / 86_400_000),
		);
		time.textContent =
			days < 14
				? ago.format(-days, "day")
				: ago.format(-Math.floor(days / 7), "week");
		time.dataset.ago = "";
	}
};
