import Chip from "@bencherdev/ui/Chip";
import Icon from "@bencherdev/ui/Icon";
import Segmented from "@bencherdev/ui/Segmented";
import { Show } from "solid-js";
import DimensionFilters, {
	type FilterNames,
} from "../reports/DimensionFilters";
import {
	type ChangepointsSearch,
	type ChangepointsStatus,
	filterCount,
	withFilter,
} from "./search";

const STATUSES: { value: ChangepointsStatus; label: string }[] = [
	{ value: "active", label: "Active" },
	{ value: "dismissed", label: "Dismissed" },
	{ value: "silenced", label: "Silenced" },
	{ value: "withdrawn", label: "Withdrawn" },
];

/** The status and the filters of the Changepoints list, and the version a link may narrow it to. */
const Controls = (props: {
	search: ChangepointsSearch;
	names: FilterNames;
	/** The version the link names, as the API read it; undefined until it answers. */
	version: string | undefined;
	onSearch: (search: ChangepointsSearch) => void;
}) => (
	<div class="toolbar al-controls">
		<span class="eyebrow al-wide">Status</span>
		<Segmented
			name="cp-status"
			class="al-status"
			aria-label="Status"
			options={STATUSES}
			value={props.search.status}
			onChange={(status) => props.onSearch({ ...props.search, status })}
		/>
		<span class="eyebrow al-wide">Filters</span>
		<span class="al-filters">
			<DimensionFilters
				values={props.search}
				names={props.names}
				onPick={(filter, uuid) =>
					props.onSearch(withFilter(props.search, filter, uuid))
				}
				clearable={filterCount(props.search) > 0}
				onClear={() => props.onSearch({ status: props.search.status })}
			/>
			<Show when={props.search.version}>
				<Chip
					label="version"
					on
					aria-label={`Remove the version filter ${props.version ?? ""}`.trim()}
					onClick={(event) => {
						// The focus moves to the first filter first, so it never falls with the chip.
						event.currentTarget.parentElement
							?.querySelector<HTMLElement>(".ui-chip")
							?.focus();
						const next = { ...props.search };
						delete next.version;
						props.onSearch(next);
					}}
				>
					{props.version ?? "…"} <Icon name="close" />
				</Chip>
			</Show>
		</span>
	</div>
);

export default Controls;
