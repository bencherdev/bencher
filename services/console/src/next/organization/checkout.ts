import type { JsonConsoleUser, JsonPlanCheckout } from "../../types/bencher";
import type { Api, ApiError } from "../api";

/** What Billing shows of Stripe's return, from a checkout that sells only Pro. */
export interface Enrollment {
	status: "enrolling" | "enrolled" | "failed";
	error?: unknown;
}

/** The checkout session Stripe's return to Billing names, for the API to record and check, or nothing for any other link. */
export const checkoutReturn = (
	search: string,
): JsonPlanCheckout | undefined => {
	const checkout = new URLSearchParams(search).get("checkout");
	return checkout ? { checkout } : undefined;
};

const CONFLICT = 409;
// The API's one conflict for an organization that already holds a plan,
// which a replayed return meets once its plan is recorded.
const HAS_PLAN = "Organization already has a plan";

// By shape, not by class: the approval page records a plan too, and an import
// of the console's API would move that out of the console's first load.
const hasPlan = (error: unknown) => {
	const { status, message } = error as Partial<ApiError>;
	return status === CONFLICT && message?.includes(HAS_PLAN) === true;
};

/** Record the plan the return names, then `reread` the usage, so the outcome shows with the plan it bought. */
export const recordCheckout = async (
	api: Pick<Api, "send">,
	organization: string,
	search: string,
	reread: () => Promise<void>,
	show: (enrollment: Enrollment | undefined) => void,
) => {
	const plan = checkoutReturn(search);
	if (!plan) {
		show(undefined);
		return;
	}
	try {
		await api.send("POST", `/v0/organizations/${organization}/plan`, plan);
	} catch (error) {
		if (!hasPlan(error)) {
			show({ status: "failed", error });
			return;
		}
	}
	await reread();
	show({ status: "enrolled" });
};

/**
 * Record the plan of Stripe's return to Billing, and show how it went. An
 * account with no project bought the plan for its first one, so it goes on to
 * its setup.
 */
export const finishCheckout = async (
	api: Api,
	organization: string,
	search: string,
	reread: () => Promise<void>,
	show: (enrollment: Enrollment | undefined) => void,
	reader: string,
	navigate: (to: string, options: { replace: boolean }) => void,
) => {
	const account = api
		.get<JsonConsoleUser>(`/v0/console/users/${reader}`)
		.catch(() => undefined);
	let result: Enrollment | undefined;
	await recordCheckout(api, organization, search, reread, (enrollment) => {
		result = enrollment;
	});
	if (
		result?.status === "enrolled" &&
		(await account)?.data.projects.length === 0
	) {
		navigate("/setup", { replace: true });
	} else {
		show(result);
	}
};
