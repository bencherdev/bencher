import Segmented from "@bencherdev/ui/Segmented";
import type { PlotPoints } from "./types";

const POINTS = [
	{ value: "reports", label: "Reports" },
	{ value: "median", label: "Median" },
] as const;

/** Each report's points or each version's median, beside the other view controls of every plot that has them. */
const PointsControl = (props: {
	value: PlotPoints;
	onChange: (points: PlotPoints) => void;
}) => (
	<span class="ex-pair">
		<span class="eyebrow" aria-hidden="true">
			Points
		</span>
		<Segmented
			name="plot-points"
			aria-label="Points"
			options={POINTS}
			value={props.value}
			onChange={props.onChange}
		/>
	</span>
);

export default PointsControl;
