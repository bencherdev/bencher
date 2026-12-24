import Tooltip from "@bencherdev/ui/Tooltip";
import { WHOLE_RUN } from "../profile/view";

/** A row's way to the profile of its report: an icon in the row, and words in its expansion. */
const RowProfile = (props: {
	href: string;
	words: boolean;
	onFollow: (event: MouseEvent) => void;
}) =>
	props.words ? (
		<div>
			<a
				class="lnk"
				href={props.href}
				onClick={(event) => props.onFollow(event)}
				noScroll
			>
				{WHOLE_RUN}
			</a>
		</div>
	) : (
		<Tooltip tip={WHOLE_RUN}>
			<a
				class="lr-go"
				href={props.href}
				onClick={(event) => props.onFollow(event)}
				noScroll
			>
				{/* Drawn here, not in Icon's set, whose glyphs every page loads. */}
				<svg
					class="ui-icon"
					data-size="sm"
					viewBox="0 0 24 24"
					fill="none"
					stroke="currentColor"
					stroke-width="2"
					stroke-linecap="round"
					stroke-linejoin="round"
					aria-hidden="true"
				>
					<path d="M12 3c.5 4 5.5 6 5.5 11a5.5 5.5 0 0 1-11 0c0-2 1-3.5 2-4.5.3 1.5 1 2.3 2 2.5C10 9 10.5 6 12 3z" />
				</svg>
				<span class="sr-only">{WHOLE_RUN}</span>
			</a>
		</Tooltip>
	);

export default RowProfile;
