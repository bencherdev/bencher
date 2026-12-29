import Banner from "@bencherdev/ui/Banner";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import { useNavigate } from "@solidjs/router";
import {
	Match,
	Show,
	Switch,
	createEffect,
	createSignal,
	onCleanup,
} from "solid-js";
import type { JsonOAuthAuthorization } from "../../types/bencher";
import { useAccount } from "../account/context";
import type { Api } from "../api";
import { ApiError } from "../api";
import ContentSkeleton from "../ContentSkeleton";
import { projectPath } from "../paths";
import { useQueryResult } from "../query";
import Page, { Wait } from "./Page";
import type { Plain } from "./query";
import { type Row, repositoryName, todoRow } from "./steps";
import Steps from "./Steps";

/** How often the page asks whether the CLI has used its code. */
const POLL = 2_000;
/** How long the CLI takes at most, before the page offers the approval again. */
const LATE = 30_000;

const requestQuery = (api: Api, uuid: string) => ({
	queryKey: ["console", "setup-request", uuid],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(
			await api.get<Plain<JsonOAuthAuthorization>>(
				`/v0/oauth/authorizations/${encodeURIComponent(uuid)}`,
				signal,
			)
		).data,
	refetchInterval: POLL,
	meta: { unfinished: () => true },
});

/** Where the approval of a request is, in whatever state it is. */
const approvalPath = (uuid: string) =>
	`/auth/authorize?${new URLSearchParams({ request: uuid })}`;
/** Leave the console for a page that Back does not come back from. */
export const leave = { to: (path: string) => location.replace(path) };

/** A setup that is approved, whose code the Bencher CLI has yet to use. It gives way to the project by itself. */
const Request = (props: { uuid: string }) => {
	const { api } = useAccount();
	const navigate = useNavigate();
	const request = useQueryResult(() => requestQuery(api, props.uuid));
	const [isLate, setLate] = createSignal(false);
	const timer = setTimeout(() => setLate(true), LATE);
	onCleanup(() => clearTimeout(timer));

	const isApproved = () => request().data?.setup?.state === "approved";
	const isGone = () => {
		const { error } = request();
		return error instanceof ApiError && error.kind === "not_found";
	};
	createEffect(() => {
		const { data } = request();
		const setup = data?.setup;
		if (setup?.state === "redeemed") {
			navigate(
				`${setup.project ? projectPath(setup.project) : "/console/"}setup`,
				{
					replace: true,
					resolve: false,
				},
			);
		} else if (isGone() || (data && !isApproved())) {
			// The approval's page says how any other request stands.
			leave.to(approvalPath(props.uuid));
		}
	});
	const device = () => request().data?.device;
	/** The one repository that the CLI proposed. Of several, only the approval knows which. */
	const repository = () => {
		const [first, ...others] =
			request().data?.setup?.proposal?.repositories ?? [];
		// GitHub's own words of it are there only for a repository on this server's GitHub.
		return first && others.length === 0
			? repositoryName(first.repository, first.github !== undefined)
			: undefined;
	};
	const rows = (): Row[] => [
		{
			step: "approved",
			name: "Approved",
			mark: "ask",
			data: device() ? [{ text: device() ?? "" }] : [],
			state: { kind: "text", text: "Waiting for the code" },
			actions: [],
		},
		todoRow("repository_linked"),
		todoRow("baseline"),
		todoRow("pull_request"),
		todoRow("checked"),
	];

	return (
		<Switch fallback={<ContentSkeleton />}>
			<Match when={isApproved()}>
				<Page name={repository()} room steps={<Steps rows={rows()} />}>
					<Wait mark="now" text={`Waiting for ${device() ?? "the CLI"}`} />
					<div class="su-line">
						<Show when={isLate()}>
							<span class="spacer" />
							<ButtonLink variant="primary" href={approvalPath(props.uuid)}>
								Continue
							</ButtonLink>
						</Show>
					</div>
				</Page>
			</Match>
			<Match when={request().error && !isGone()}>
				<main class="page">
					<Banner status="error" role="alert" class="load-error">
						<span class="grow">The setup did not load</span>
						<ButtonLink size="sm" href={approvalPath(props.uuid)}>
							Continue
						</ButtonLink>
					</Banner>
				</main>
			</Match>
		</Switch>
	);
};

export default Request;
