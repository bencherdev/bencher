import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import * as Sentry from "@sentry/astro";
import { Show, createSignal, onMount } from "solid-js";
import { ORGANIZATIONS_PATH, USERS_PATH } from "../../../next/paths";
import { signInHref } from "../../../next/reader";
import type { JsonConsoleUser } from "../../../types/bencher";
import { authUser } from "../../../util/auth";
import { httpGet } from "../../../util/http";
import { forwardParams } from "../../../util/notify";
import { removeOnboardProjectKey } from "../../../util/onboard";
import { getOrganization, setOrganization } from "../../../util/organization";
import { useNavigate, useSearchParams } from "../../../util/url";
import { init_valid, validPlanLevel } from "../../../util/valid";
import { PLAN_PARAM } from "../../auth/auth";
import { consoleDestination } from "./destination";

const ConsoleRedirect = () => {
	const user = authUser();
	const navigate = useNavigate();
	const [searchParams] = useSearchParams();
	const [failed, setFailed] = createSignal(false);
	const [busy, setBusy] = createSignal(false);

	const pathOf = (reader: JsonConsoleUser) => {
		// Arriving with a plan, as from Pricing, means the visitor wants to sign up
		// for that plan, so they go to an organization's billing.
		const destination = consoleDestination(
			reader,
			getOrganization()?.slug,
			validPlanLevel(searchParams[PLAN_PARAM]),
		);
		switch (destination.kind) {
			case "project":
				return destination.path;
			case "organization":
				return forwardParams(
					`${ORGANIZATIONS_PATH}/${destination.slug}/billing`,
					[PLAN_PARAM],
					[],
				);
			case "organizations":
				return `${USERS_PATH}/${reader.slug}/organizations`;
			case "setup":
				return "/console/setup";
		}
	};
	const redirect = async () => {
		if (!user) {
			location.replace(signInHref(`${location.pathname}${location.search}`));
			return;
		}
		setBusy(true);
		try {
			await init_valid();
			const { data } = await httpGet(`/v0/console/users/${user.uuid}`);
			const reader: JsonConsoleUser = data;
			const [only, ...others] = reader.organizations;
			if (only && others.length === 0) {
				setOrganization(only);
			}
			navigate(pathOf(reader), { replace: true });
		} catch (error) {
			console.error(error);
			Sentry.captureException(error);
			setFailed(true);
		} finally {
			setBusy(false);
		}
	};
	onMount(() => {
		removeOnboardProjectKey();
		void redirect();
	});

	return (
		<Show when={failed()}>
			<main class="page">
				<Banner status="error" role="alert" class="load-error">
					<span class="grow">The console did not load</span>
					<Button size="sm" disabled={busy()} onClick={() => void redirect()}>
						Retry
					</Button>
				</Banner>
			</main>
		</Show>
	);
};

export default ConsoleRedirect;
