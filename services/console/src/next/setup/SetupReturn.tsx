import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import Skeleton from "@bencherdev/ui/Skeleton";
import { useNavigate } from "@solidjs/router";
import { useQueryClient } from "@tanstack/solid-query";
import { Show, createSignal, onMount } from "solid-js";
import type {
	JsonGitHubRepositories,
	JsonNewInstallRequest,
} from "../../types/bencher";
import { useAccount } from "../account/context";
import { ApiError } from "../api";
import { failureOf as refusalOf } from "../pages/Settings";
import { connectionsPath, projectPath } from "../paths";
import { githubQuery } from "../settings/Connections";
import { keepAnswer } from "./answer";
import { NO_ANSWER, isAnswered } from "./failure";
import { away, startTrip, takeLeft } from "./left";
import { type Granted, giveAccess, linkRepository, ownOf } from "./link";
import { setupPath } from "./query";
import type { Trip } from "./trip";

const LINK = "Link repository";

/** A project's setup page. Its name here can be from a state that nobody has verified. */
const setupPage = (project: string) =>
	`${projectPath(encodeURIComponent(project))}setup`;

/** What did not happen, and the press that goes on from there. */
interface Failure {
	text: string;
	label: string;
	press: () => Promise<void>;
}

/**
 * The return of a trip that a project's setup page started. The press that
 * started it goes on here: the approved repository is linked and its jobs get
 * CI access, or the request to an administrator is recorded. Then the page goes
 * back to the setup.
 */
const SetupReturn = (props: {
	code: string | undefined;
	state: string | undefined;
	action: string | undefined;
	/** What the page says when it could not read what GitHub sent. */
	failed: string;
	/** From the page that loads this part, since a module that both import would be 1 more file for every page. */
	tripOf: (state: string | undefined) => Trip | undefined;
}) => {
	const { api } = useAccount();
	const navigate = useNavigate();
	const client = useQueryClient();
	const { code, action, failed } = props;
	const left = takeLeft();
	const isRequest = action === "request";
	// Without a state only a request comes here. A code with none is never
	// exchanged: it can be from the link of somebody else.
	const state = props.state ?? left;
	const trip = props.tripOf(state);
	const [project, setProject] = createSignal(trip?.project);
	const [failure, setFailure] = createSignal<Failure>();
	const [busy, setBusy] = createSignal(false);

	const press = async (work: () => Promise<void>) => {
		setBusy(true);
		await work();
		setBusy(false);
	};
	const goBack = (project: string) =>
		navigate(setupPage(project), { replace: true, resolve: false });

	/** GitHub sends a person who has the app straight back, so the link can start over. */
	const restart = (project: string) => async () => {
		try {
			away.to(await startTrip(api, project, "authorize"));
		} catch (error) {
			setFailure({
				text: failureOf(error, "Bencher did not start the link"),
				label: LINK,
				press: restart(project),
			});
		}
	};

	const grant = (project: string, repository: string) => async () => {
		try {
			await giveAccess(api, project, repository);
			goBack(project);
		} catch (error) {
			refuse(project, repository, error);
		}
	};
	const refuse = (project: string, repository: string, error: unknown) =>
		setFailure({
			text: failureOf(error, `Bencher did not give ${repository} CI access`),
			label: "Grant CI access",
			press: grant(project, repository),
		});

	const link = (project: string, granted: Granted) => async () => {
		const { full_name } = granted;
		try {
			const { refused } = await linkRepository(api, project, granted);
			if (refused === undefined) {
				goBack(project);
			} else {
				refuse(project, full_name, refused);
			}
		} catch (error) {
			setFailure({
				text: failureOf(error, `Bencher did not link ${full_name}`),
				label: LINK,
				press: isSpent(error) ? restart(project) : link(project, granted),
			});
		}
		// What the cache holds of the link predates this press.
		client.invalidateQueries({ queryKey: githubQuery(api, project).queryKey });
	};

	/** Link the setup's own repository, and no other one. The setup page says why it did not. */
	const linkOwn = async (returned: JsonGitHubRepositories) => {
		const { project } = returned;
		const own = ownOf(returned);
		if (own?.grant) {
			const { full_name, grant } = own;
			await link(project, { full_name, grant })();
			return;
		}
		keepAnswer(
			project,
			own
				? { kind: "approval", href: own.installation_url }
				: { kind: "missing" },
		);
		goBack(project);
	};

	const request = (project: string, state: string) => async () => {
		const body: JsonNewInstallRequest = { state };
		try {
			await api.send("POST", `${setupPath(project)}/install-request`, body);
			goBack(project);
		} catch (error) {
			setFailure({
				text: failureOf(
					error,
					"Bencher did not record the request to your administrator",
				),
				label: "Try again",
				press: request(project, state),
			});
		}
	};

	const exchange = (project: string) => async () => {
		const unread = (text: string) =>
			setFailure({ text, label: LINK, press: restart(project) });
		if (!(code && state)) {
			unread(failed);
			return;
		}
		try {
			const { data } = await api.send<JsonGitHubRepositories>(
				"POST",
				"/v0/github/exchange",
				{ code, state },
			);
			setProject(data.project);
			await linkOwn(data);
		} catch (error) {
			unread(failureOf(error, failed));
		}
	};

	onMount(() => {
		if (trip?.setup) {
			void press(
				isRequest && state
					? request(trip.project, state)
					: exchange(trip.project),
			);
		}
	});

	return (
		<Show
			when={trip?.setup}
			fallback={
				<Banner status="error" role="alert" class="load-error">
					<span class="grow">{failed}</span>
					<Show when={trip}>
						{(trip) => (
							<ButtonLink size="sm" href={connectionsPath(trip().project)}>
								Back to the project
							</ButtonLink>
						)}
					</Show>
				</Banner>
			}
		>
			<Show when={failure()} fallback={<Skeleton size="card" />}>
				{(failure) => (
					<Banner status="error" role="alert" class="load-error">
						<span class="grow">{failure().text}</span>
						<Button
							variant="primary"
							size="sm"
							disabled={busy()}
							onClick={() => void press(failure().press)}
						>
							{failure().label}
						</Button>
						<Show when={project()}>
							{(project) => (
								<ButtonLink size="sm" href={setupPage(project())}>
									Back to the setup
								</ButtonLink>
							)}
						</Show>
					</Banner>
				)}
			</Show>
		</Show>
	);
};

export default SetupReturn;

/**
 * What did not happen, or that nobody knows. The words are those of Settings,
 * whose file loads with this part anyway: a build in which only its other pages
 * import it gives that file no name, and Settings then finds its code late.
 */
const failureOf = (error: unknown, failed: string) =>
	isAnswered(error) ? refusalOf(error, failed) : NO_ANSWER;

/** Whether the API refused a grant for good, as after its ten minutes. */
const isSpent = (error: unknown) => {
	if (!(error instanceof ApiError)) {
		return false;
	}
	try {
		return JSON.parse(error.message)?.error_code === "github_grant_invalid";
	} catch {
		return false;
	}
};
