import { useLocation, useNavigate } from "@solidjs/router";
import { Show, createEffect, createSignal } from "solid-js";
import { useAccount } from "../account/context";
import { projectPath } from "../paths";
import { consoleUserQuery } from "../queries";
import { useQueryResult } from "../query";
import Page from "./Page";
import { serverOf } from "./prompt";
import Request from "./Request";
import Start, { BEFORE } from "./Start";
import Steps from "./Steps";
import type { Way } from "./Tabs";

/** The setup of an account that has no project yet, or one that a request of `bencher init` is for. */
const AccountSetup = () => {
	const location = useLocation();
	const request = () => new URLSearchParams(location.search).get("request");
	return (
		<Show when={request()} fallback={<NewSetup />} keyed>
			{(request) => <Request uuid={request} />}
		</Show>
	);
};

export default AccountSetup;

const NewSetup = () => {
	const { api, reader } = useAccount();
	const navigate = useNavigate();
	const [way, setWay] = createSignal<Way>("agent");
	// Read again when the tab comes back, by which time the CLI can have made the project.
	const account = useQueryResult(() => ({
		...consoleUserQuery(api, reader().uuid),
		refetchOnMount: "always" as const,
		refetchOnWindowFocus: "always" as const,
	}));
	/** The projects of the first answer since this page opened. */
	let known: Set<string> | undefined;
	createEffect(() => {
		const { data, isFetchedAfterMount } = account();
		if (!(data && isFetchedAfterMount)) {
			return;
		}
		const arrived =
			known && data.projects.find(({ uuid }) => !known?.has(uuid));
		known ??= new Set(data.projects.map(({ uuid }) => uuid));
		if (arrived) {
			navigate(`${projectPath(arrived.slug)}setup`, {
				replace: true,
				resolve: false,
			});
		}
	});
	return (
		<Page steps={<Steps rows={BEFORE} />}>
			<Start server={serverOf(apiUrl())} way={way()} onWay={setWay} />
		</Page>
	);
};

/** The API's URL, as the page's server wrote it on the console's own element. */
const apiUrl = () => document.getElementById("console")?.dataset.apiUrl;
