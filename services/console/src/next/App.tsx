import { Router } from "@solidjs/router";
import { type QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { Match, Suspense, Switch, createSignal } from "solid-js";
import { AccountContext } from "./account/context";
import AccountLayout from "./account/Layout";
import { accountPage } from "./account/paths";
import type { Api } from "./api";
import { FlushContext } from "./flush";
import Layout from "./Layout";
import { CONSOLE_PATH, organizationOf } from "./paths";
import { useReturnToPlace } from "./place";
import { type Reader, type ReaderOf, readerOf, rememberReader } from "./reader";
import { CONSOLE_ROUTES, OrganizationLayout, PROJECTS_ROUTE } from "./routes";

const App = (props: {
	client: QueryClient;
	api: Api;
	reader: Reader;
	flush: () => Promise<void>;
	/** Signs the reader out. */
	signOut: () => void;
	/** The API's URL. */
	host: string;
}) => {
	useReturnToPlace();
	const [reader, setReader] = createSignal(props.reader);
	const keepUser = (user: ReaderOf) => {
		const next = readerOf(user);
		setReader(next);
		rememberReader(localStorage, next);
	};
	return (
		<QueryClientProvider client={props.client}>
			<FlushContext.Provider value={props.flush}>
				<AccountContext.Provider
					value={{
						api: props.api,
						reader,
						keepUser,
						signOut: props.signOut,
					}}
				>
					<Router
						base={CONSOLE_PATH}
						root={(section) => (
							<Switch
								fallback={
									<Layout
										{...section}
										api={props.api}
										reader={reader()}
										host={props.host}
										route={PROJECTS_ROUTE}
										signOut={props.signOut}
									/>
								}
							>
								<Match when={accountPage(section.location.pathname)}>
									<AccountLayout>{section.children}</AccountLayout>
								</Match>
								<Match when={organizationOf(section.location.pathname)}>
									<Suspense>
										<OrganizationLayout>{section.children}</OrganizationLayout>
									</Suspense>
								</Match>
							</Switch>
						)}
					>
						{CONSOLE_ROUTES}
					</Router>
				</AccountContext.Provider>
			</FlushContext.Provider>
		</QueryClientProvider>
	);
};

export default App;
