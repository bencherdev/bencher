import Button from "@bencherdev/ui/Button";
import Dialog from "@bencherdev/ui/Dialog";
import Icon from "@bencherdev/ui/Icon";
import TextInput from "@bencherdev/ui/TextInput";
import { type QueryClient, useQueryClient } from "@tanstack/solid-query";
import { Show, createMemo, createSignal, useContext } from "solid-js";
import type {
	JsonConsoleUser,
	JsonConsoleUserProject,
} from "../../types/bencher";
import type { Api } from "../api";
import { accountPath } from "../account/paths";
import { FlushContext } from "../flush";
import { CLASSIC_ORGANIZATION, forgetVersion } from "../memory";
import { consoleUserQuery } from "../queries";
import { useQueryResult } from "../query";
import { contractQuery } from "./contract";
import { withOrganization } from "./data";
import { useAccount } from "../account/context";
// The confirmation's wording and the organization's own list, from General's
// chunk, which loaded this dialog, rather than a shared one.
import {
	failureOf,
	goneWith,
	organizationProjectsQuery,
} from "../pages/OrgGeneral";

/**
 * The organization's projects from every cached user's list that holds it,
 * each list holding all of them; nothing when no list holds it, as when a
 * server admin opens another user's organization by its address.
 */
const cachedProjects = (client: QueryClient, organization: string) => {
	const found = new Map<string, JsonConsoleUserProject>();
	let held = false;
	for (const [, user] of client.getQueriesData<JsonConsoleUser>({
		queryKey: ["console", "user"],
	})) {
		if (user?.organizations.some(({ uuid }) => uuid === organization)) {
			held = true;
			for (const project of user.projects) {
				if (project.organization === organization) {
					found.set(project.uuid, project);
				}
			}
		}
	}
	return held ? [...found.values()] : undefined;
};

/**
 * The organization's own list, fetched as the reader heads for Delete once
 * their bootstrap is in, if no cached list holds the organization.
 */
export const prefetchGone = (
	client: QueryClient,
	api: Api,
	organization: { uuid: string; slug: string },
) =>
	cachedProjects(client, organization.uuid)
		? undefined
		: client.query(organizationProjectsQuery(api, organization.slug));

/**
 * Deleting cannot be undone, so it waits for the reader to type the slug,
 * exactly; then the reader lands on their organizations. A live Enterprise
 * plan ends only with its contract, so it offers the Enterprise contact
 * instead.
 */
const DeleteOrganization = (props: {
	organization: { uuid: string; slug: string };
	onDismiss: () => void;
	/** Where the browser goes once the organization is gone. */
	leave?: (href: string) => void;
}) => {
	const { api, reader } = useAccount();
	const client = useQueryClient();
	const flush = useContext(FlushContext);
	const user = useQueryResult(() => consoleUserQuery(api, reader().uuid));
	// Until the plan answers, the delete stays, and the API's refusal says why.
	const contract = useQueryResult(() =>
		contractQuery(api, props.organization.uuid),
	);
	const [typed, setTyped] = createSignal("");
	const [deleting, setDeleting] = createSignal(false);
	const [failed, setFailed] = createSignal<{ error: unknown }>();
	// Read again as the reader's bootstrap arrives.
	const cached = createMemo(
		() => user().data && cachedProjects(client, props.organization.uuid),
	);
	// Only for an organization no cached list holds, which a server admin may
	// delete, and never once a delete starts, which empties every list.
	const listed = useQueryResult(() => ({
		...organizationProjectsQuery(api, props.organization.slug),
		enabled: !deleting() && user().isSuccess && cached() === undefined,
	}));
	// Held while a delete runs, as it takes the organization out of the cache.
	const projects = createMemo<readonly { name: string; slug: string }[]>(
		(held) => (deleting() ? held : (cached() ?? listed().data ?? [])),
		[],
	);
	const clause = () => goneWith(projects().map(({ name }) => name));
	const remove = async () => {
		const { uuid, slug } = props.organization;
		setDeleting(true);
		setFailed(undefined);
		// With no cached list holding it, the organization's own list, still
		// loading or failed, must answer before the delete takes it away.
		const gone = (
			cached() ??
			(await client.query(organizationProjectsQuery(api, slug)).catch(() => []))
		).map((project) => project.slug);
		try {
			await api.send("DELETE", `/v0/organizations/${uuid}`);
		} catch (error) {
			setFailed({ error });
			setDeleting(false);
			return;
		}
		for (const project of gone) {
			forgetVersion(localStorage, project);
		}
		client.removeQueries({
			predicate: ({ queryKey: [scope, key, project] }) =>
				(scope === "organization" && (key === uuid || key === slug)) ||
				(scope === "console" && gone.includes(project as string)),
		});
		// A server admin may have another user's list cached, which held it too.
		client.setQueriesData<JsonConsoleUser>(
			{ queryKey: ["console", "user"] },
			(current) => current && withOrganization(current, uuid, undefined),
		);
		localStorage.removeItem(CLASSIC_ORGANIZATION);
		// Leaving the app first would keep the organization in the browser's store.
		await flush();
		(props.leave ?? ((href) => location.assign(href)))(
			accountPath(reader().slug, "organizations"),
		);
	};
	return (
		<Dialog
			role="alertdialog"
			aria-labelledby="del-title"
			aria-describedby={clause() ? "del-desc" : undefined}
			onDismiss={props.onDismiss}
		>
			<div class="ui-dialog-head">
				<h2 id="del-title">Delete {props.organization.slug}?</h2>
				<Button
					variant="ghost"
					iconOnly
					aria-label="Close"
					onClick={props.onDismiss}
				>
					<Icon name="close" />
				</Button>
			</div>
			<div class="ui-dialog-body">
				<Show when={clause()}>
					{(text) => (
						<p id="del-desc" class="text2">
							{text()}
						</p>
					)}
				</Show>
				<div class="field">
					<label for="del-slug" class="text2 sm">
						Type <b class="mono">{props.organization.slug}</b> to confirm
					</label>
					<TextInput
						id="del-slug"
						class="mono"
						value={typed()}
						onInput={(event) => setTyped(event.currentTarget.value)}
						slug
						autofocus
					/>
				</div>
				<Show when={failed()}>
					{(failure) => (
						<p class="ferror" role="alert">
							<span>
								{failureOf(
									failure().error,
									"Bencher did not delete the organization",
								)}
							</span>
						</p>
					)}
				</Show>
			</div>
			<div class="ui-dialog-foot">
				<Button onClick={props.onDismiss}>Cancel</Button>
				<Show
					when={!contract().data}
					fallback={
						<a
							class="ui-button"
							data-variant="secondary"
							href="https://calendly.com/bencher/demo"
							target="_blank"
							rel="noreferrer"
						>
							Contact us
						</a>
					}
				>
					<Button
						variant="destructive"
						disabled={
							typed().trim().toLowerCase() !== props.organization.slug ||
							deleting()
						}
						onClick={remove}
					>
						Delete organization
					</Button>
				</Show>
			</div>
		</Dialog>
	);
};

export default DeleteOrganization;
