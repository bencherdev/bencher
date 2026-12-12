import { changepointsPath } from "../changepoints/paths";
import { projectPath } from "../paths";
import { BADGE_MAX, formatCount } from "../plot/count";

/** The Alerts tab's two lists, each with its active count once the shell's project has it. */
const AlertsTabs = (props: {
	slug: string;
	current: "limits" | "changepoints";
	limits: number | undefined;
	changepoints: number | undefined;
}) => (
	<nav class="dm-lists" aria-label="Alerts">
		<a
			href={projectPath(props.slug, "alerts")}
			aria-current={props.current === "limits" ? "page" : undefined}
		>
			Boundary Limits
			<Count count={props.limits} />
		</a>
		<a
			href={changepointsPath(props.slug)}
			aria-current={props.current === "changepoints" ? "page" : undefined}
		>
			Changepoints
			<Count count={props.changepoints} />
		</a>
	</nav>
);

export default AlertsTabs;

/** A count, capped as the shell's badge caps it, in a box that holds its widest, so its arrival moves no tab. */
const Count = (props: { count: number | undefined }) => (
	<>
		{" "}
		<span
			class="th-quiet"
			style={{
				display: "inline-block",
				"min-width": "3ch",
				"font-variant-numeric": "tabular-nums",
			}}
		>
			{formatCount(props.count, BADGE_MAX)}
		</span>
	</>
);
