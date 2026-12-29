import Icon from "@bencherdev/ui/Icon";
import Truncate from "@bencherdev/ui/Truncate";
import { type JSX, Show } from "solid-js";
import type {
	JsonConsoleAuthor,
	JsonReportAlertsCounts,
} from "../../types/bencher";
import { formatCount } from "../plot/count";

/** The active alerts, then every alert raised. */
export const Alerts = (props: { alerts: JsonReportAlertsCounts }) => (
	<span class="reports-alerts">
		<Show when={props.alerts.active > 0}>
			<span class="reports-active">
				<span class="reports-dot" aria-hidden="true" />
				{formatCount(props.alerts.active)} active
			</span>{" "}
		</Show>
		<Show
			when={props.alerts.total > 0}
			fallback={<span class="reports-quiet">0</span>}
		>
			<span class="reports-quiet">{formatCount(props.alerts.total)} total</span>
		</Show>
	</span>
);

// Keyed by value, so the generated enum stays out of the bundle.
const MARKS = {
	key: { icon: "key", label: "Project key" },
	ci: { icon: "github", label: "CI" },
	user: { icon: "user", label: "User" },
} as const satisfies Record<`${JsonConsoleAuthor["kind"]}`, object>;

/** Who sent a report: a project key, a job with CI access, or a person. */
export const Author = (props: {
	author: JsonConsoleAuthor;
	children?: JSX.Element;
}) => {
	const mark = () => MARKS[props.author.kind];
	return (
		<span class="reports-by">
			<span role="img" aria-label={mark().label}>
				<Icon name={mark().icon} />
			</span>
			<Truncate text={props.author.name} tail />
			{props.children}
		</span>
	);
};

/** A count nothing has landed for yet. */
export const Dash = () => <span class="rn-dash">-</span>;
