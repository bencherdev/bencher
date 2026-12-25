import * as Sentry from "@sentry/astro";
import bencher_valid_init, {
	type InitOutput,
	is_valid_email,
	is_valid_jwt,
	is_valid_resource_name,
	is_valid_plan_level,
	is_valid_slug,
	is_valid_user_name,
} from "bencher_valid";
import bencher_valid_wasm from "bencher_valid/bencher_valid_bg.wasm?url";

export type InitValid = undefined | InitOutput;

export const init_valid = async (): Promise<InitValid> => {
	try {
		return await bencher_valid_init({ module_or_path: bencher_valid_wasm });
	} catch (error) {
		console.error(error);
		Sentry.captureException(error);
		return;
	}
};

export const validString = (
	input: string,
	validator: (input: string) => boolean,
): boolean => validator(input.trim());

export const validOptionString = (
	input: undefined | null | string,
	validator: (input: string) => boolean,
): boolean => {
	if (typeof input !== "string" || input.length === 0) {
		return false;
	}
	return validString(input, validator);
};

export const validUserName = (user_name: string): boolean =>
	validString(user_name, is_valid_user_name);

export const validResourceName = (resource_name: string): boolean =>
	validString(resource_name, is_valid_resource_name);

export const validSlug = (slug: undefined | null | string): boolean =>
	validOptionString(slug, is_valid_slug);

export const validEmail = (email: undefined | null | string): boolean =>
	validOptionString(email, is_valid_email);

export const validJwt = (token: undefined | null | string): boolean =>
	validOptionString(token, is_valid_jwt);

// Bencher Plus
export const validPlanLevel = (planLevel: undefined | null | string): boolean =>
	validOptionString(planLevel, is_valid_plan_level);
