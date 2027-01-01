import { type RouteSectionProps, useLocation } from "@solidjs/router";
import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Heading from "@bencherdev/ui/Heading";
import {
	Match,
	Suspense,
	Switch,
	createEffect,
	createMemo,
	createSignal,
	on,
} from "solid-js";
import type { JsonConsoleProject } from "../types/bencher";
import type { Reader } from "./reader";
import { type Api, ApiError } from "./api";
import ContentSkeleton from "./ContentSkeleton";
import {
	forgetVersion,
	readShell,
	rememberShell,
	rememberVersion,
} from "./memory";
import { TABS, parseConsolePath, tabOf } from "./paths";
import { type Entity, ProjectContext } from "./project";
import { consoleProjectQuery } from "./queries";
import { useQueryResult } from "./query";
import Announcer from "./shell/Announcer";
import Shell from "./shell/Shell";
import { centerCurrentTab } from "./shell/scroll";

/** The shell and the page under it, for every path the router owns. */
const Layout = (
	props: RouteSectionProps & {
		api: Api;
		reader: Reader;
		host?: string | undefined;
		/** Where the router keeps project paths, under its base. */
		route?: string | undefined;
		signOut?: () => void;
	},
) => {
	const location = useLocation();
	const place = createMemo(() => parseConsolePath(location.pathname));
	const slug = () => place()?.slug ?? "";
	const tab = () => tabOf(place()?.rest ?? []);
	const reader = () => props.reader.uuid;

	const bootstrap = useQueryResult(() =>
		consoleProjectQuery(props.api, slug()),
	);
	const data = createMemo(() => bootstrap().data);
	const remembered = createMemo(() =>
		readShell(localStorage, reader(), slug()),
	);
	const alerts = () => {
		const project = data();
		return project && badgeCount(project);
	};

	createEffect(() => {
		const project = data();
		if (project) {
			rememberVersion(
				localStorage,
				slug(),
				project.project.bmf_version === 0 ? 0 : 1,
			);
			rememberShell(localStorage, reader(), slug(), {
				organization: project.organization.name,
				organizationUuid: project.organization.uuid,
				name: project.project.name,
				alerts: badgeCount(project),
				member: project.member,
			});
		}
	});

	const organization = () => {
		const project = data();
		if (project) {
			return {
				name: project.organization.name,
				uuid: project.organization.uuid,
			};
		}
		const memory = remembered();
		return memory
			? { name: memory.organization, uuid: memory.organizationUuid }
			: undefined;
	};

	const [entity, setEntity] = createSignal<Entity>();
	const title = createMemo(() => {
		const shown = entity();
		const label =
			shown && !shown.left()
				? `${shown.name} | ${shown.kind}`
				: TABS.find((entry) => entry.tab === tab())?.label;
		const name = data()?.project.name ?? remembered()?.name ?? slug();
		return label ? `${label} | ${name} | Bencher` : `${name} | Bencher`;
	});
	createEffect(() => {
		document.title = title();
	});

	let tabs: HTMLElement | undefined;
	// A count arriving widens the Alerts tab and can push the current tab out of view.
	createEffect(on([tab, alerts], () => centerCurrentTab(tabs)));

	// Data already seen keeps the page up; only a project never loaded shows a failure.
	const failure = () => {
		const { error } = bootstrap();
		return data() || !error
			? undefined
			: error instanceof ApiError
				? error.kind
				: "network";
	};

	const gone = () => failure() === "not_found" || failure() === "forbidden";
	// A project that no longer answers must not stay the reader's landing.
	createEffect(() => {
		if (gone()) {
			forgetVersion(localStorage, slug());
		}
	});

	return (
		<ProjectContext.Provider
			value={{
				api: props.api,
				slug,
				host: props.host,
				route: props.route,
				bootstrap: data,
				entity: setEntity,
			}}
		>
			<Shell
				slug={slug()}
				tab={tab()}
				organization={organization()}
				project={data()?.project.name ?? remembered()?.name}
				alerts={alerts() ?? remembered()?.alerts}
				reader={reader()}
				user={props.reader}
				signOut={props.signOut}
				tabsRef={(el) => {
					tabs = el;
				}}
			/>
			<Announcer path={location.pathname} title={title()} />
			<Switch
				fallback={
					<Suspense fallback={<ContentSkeleton />}>{props.children}</Suspense>
				}
			>
				<Match when={gone()}>
					<ProjectNotFound />
				</Match>
				<Match when={failure()}>
					<main class="page">
						<Banner status="error" role="alert" class="load-error">
							<span class="grow">{slug()} did not load</span>
							<Button size="sm" onClick={() => bootstrap().refetch()}>
								Retry
							</Button>
						</Banner>
					</main>
				</Match>
			</Switch>
		</ProjectContext.Provider>
	);
};

export default Layout;

/** The Alerts badge's count: the active alerts and the active changepoints. */
const badgeCount = (project: JsonConsoleProject) =>
	project.active_alerts + project.active_changepoints;

const ProjectNotFound = () => (
	<main class="page">
		<div class="pagehead">
			<Heading level={1} size="xl">
				Project not found
			</Heading>
		</div>
	</main>
);
