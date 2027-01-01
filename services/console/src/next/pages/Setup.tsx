import { Show, useContext } from "solid-js";
import { ProjectContext } from "../project";
import type { batchQuery } from "../runs/query";
import AccountSetup from "../setup/Account";
import ProjectSetup from "../setup/Project";
import { adoptStyles } from "../setup/styles";

/** The setup page: a project's, or one of an account whose project the setup makes. */
const Setup = (props: {
	/** The list of runs of a project's root, which draws this until it has one. */
	poll?: () => ReturnType<typeof batchQuery>;
}) => {
	adoptStyles();
	const project = useContext(ProjectContext);
	return project ? (
		// The router keeps this page from one project to the next, and nothing of the last one may stay.
		<Show when={project.slug()} keyed>
			<ProjectSetup poll={props.poll} />
		</Show>
	) : (
		<AccountSetup />
	);
};

export default Setup;
