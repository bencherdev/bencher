import Segmented from "@bencherdev/ui/Segmented";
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

/** The status and the filters of the Changepoints list. */
const Controls = (props: {
	search: ChangepointsSearch;
	names: FilterNames;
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
		</span>
	</div>
);

export default Controls;
