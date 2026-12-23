import type { JSX } from "solid-js";

interface UncheckedCell {
	/** What the row's controls call its line. */
	name: () => string;
	/** The page of the threshold whose changepoint model watches the line. */
	watchedHref: string | undefined;
	/** Shows the run snippet that declares a threshold for the line, when one can be declared. */
	onDeclare: (() => void) | undefined;
}

/**
 * What a report's line that no threshold checked shows in place of its limit: what watches it, or
 * how to declare a threshold for it. Only a report's page loads it.
 */
export const uncheckedCell = ({
	name,
	watchedHref,
	onDeclare,
}: UncheckedCell): JSX.Element =>
	watchedHref ? (
		<a
			class="lnk lr-quiet"
			href={watchedHref}
			aria-label={`A changepoint model watches ${name()}. Open its threshold.`}
		>
			changepoint model
		</a>
	) : (
		onDeclare && (
			<button
				type="button"
				class="lnk lr-quiet"
				aria-label={`No threshold checks ${name()}. Show the run snippet that declares one.`}
				onClick={onDeclare}
			>
				no threshold
			</button>
		)
	);
