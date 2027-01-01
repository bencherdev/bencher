import Banner from "@bencherdev/ui/Banner";
import Heading from "@bencherdev/ui/Heading";
import Skeleton from "@bencherdev/ui/Skeleton";
import { useNavigate } from "@solidjs/router";
import { useQueryClient } from "@tanstack/solid-query";
import { Show, createSignal, lazy, onMount } from "solid-js";
import type { JsonGitHubRepositories } from "../../types/bencher";
import { useAccount } from "../account/context";
import { takeGitHubReturn } from "../astro/githubReturn";
import { PROJECTS_PATH, connectionsPath } from "../paths";
import { githubQuery, hold } from "../settings/Connections";
import { tripOf } from "../setup/trip";
import { failureOf } from "./Settings";

const SetupReturn = lazy(() => import("../setup/SetupReturn"));

const FAILED = "Bencher did not read your GitHub repositories";

/**
 * Where GitHub sends the reader back with a code, which the page's first
 * script took from the URL: the code becomes the repositories the reader may
 * link, shown in the project's Connections. A trip that a setup page started
 * goes on in `SetupReturn`.
 */
const GitHub = () => {
	const { api } = useAccount();
	const navigate = useNavigate();
	const client = useQueryClient();
	const { code, state, action } = takeGitHubReturn();
	const trip = tripOf(state);
	const isSetup = trip?.setup || (action === "request" && !trip);
	// An administrator who approved the request of somebody else, whose trip this is not.
	const isApproved =
		state === undefined && (action === "install" || action === "update");
	const [failure, setFailure] = createSignal<string>();
	onMount(async () => {
		if (isSetup || isApproved) {
			return;
		}
		if (!(code && state)) {
			setFailure(FAILED);
			return;
		}
		try {
			const { data } = await api.send<JsonGitHubRepositories>(
				"POST",
				"/v0/github/exchange",
				{ code, state },
			);
			hold(data);
			// What the cache holds of the link predates the trip to GitHub.
			client.invalidateQueries({
				queryKey: githubQuery(api, data.project).queryKey,
			});
			navigate(connectionsPath(data.project), {
				replace: true,
				resolve: false,
			});
		} catch (error) {
			setFailure(failureOf(error, FAILED));
		}
	});
	return (
		<main class="page">
			<div class="pagehead">
				<Heading level={1} size="xl">
					GitHub
				</Heading>
			</div>
			<Show when={isSetup}>
				<SetupReturn
					code={code}
					state={state}
					action={action}
					failed={FAILED}
					tripOf={tripOf}
				/>
			</Show>
			<Show when={isApproved}>
				<Banner status="success" role="status" class="load-error">
					<span class="grow">Bencher is installed on GitHub</span>
					<a
						class="ui-button"
						data-variant="secondary"
						data-size="sm"
						href={PROJECTS_PATH}
					>
						Projects
					</a>
				</Banner>
			</Show>
			<Show
				when={failure()}
				fallback={isSetup || isApproved ? undefined : <Skeleton size="card" />}
			>
				{(message) => (
					<Banner status="error" role="alert" class="load-error">
						<span class="grow">{message()}</span>
						<Show when={trip}>
							{(trip) => (
								<a
									class="ui-button"
									data-variant="secondary"
									data-size="sm"
									href={connectionsPath(trip().project)}
								>
									Back to the project
								</a>
							)}
						</Show>
					</Banner>
				)}
			</Show>
		</main>
	);
};

export default GitHub;
