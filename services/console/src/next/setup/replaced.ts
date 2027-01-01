import type { SetupSteps } from "./query";

/** Whether CI access came in place of the setup's key before anything used it. */
export const isKeyReplaced = ({ steps }: SetupSteps) =>
	steps.some(({ reason }) => reason === "replaced");

/**
 * Whether CI can still come to use a key that CI access came in place of: the
 * setup is not checked, and no job has signed in with that access, which ends
 * `drop_key`. An access that has ended signs no job in.
 */
export const isReplacedKeyOpen = (setup: SetupSteps) =>
	isKeyReplaced(setup) &&
	setup.checked === undefined &&
	(setup.ci.access !== "granted" || setup.change === "drop_key");
