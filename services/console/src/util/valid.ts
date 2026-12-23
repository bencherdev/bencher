import * as Sentry from "@sentry/astro";
import bencher_valid_init, {
	type InitOutput,
	is_valid_boundary,
	is_valid_email,
	is_valid_index,
	is_valid_jwt,
	is_valid_resource_name,
	is_valid_plan_level,
	is_valid_sample_size,
	is_valid_slug,
	is_valid_user_name,
	is_valid_percentage_boundary,
	is_valid_cdf_boundary,
	is_valid_iqr_boundary,
	is_valid_model,
	is_valid_window,
} from "bencher_valid";
import bencher_valid_wasm from "bencher_valid/bencher_valid_bg.wasm?url";

export const DEBOUNCE_DELAY = 10;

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

export const validateNumber = (
	input: string,
	validator: (input: number) => boolean,
): boolean => {
	if (input.length === 0) {
		return false;
	}
	if (typeof input === "string") {
		const num = Number(input.trim());
		return validator(num);
	}
	return false;
};

export const validU32 = (input: undefined | number | string): boolean => {
	if (input === undefined || input === null) {
		return false;
	}
	if (typeof input === "string" && input.length === 0) {
		return false;
	}
	const num = Number(input);
	return Number.isInteger(num) && num >= 0 && num <= 4_294_967_295;
};

const validNumberStr = (
	numberStr: undefined | number | string,
	validator: (input: number) => boolean,
): boolean =>
	validU32(numberStr) && validateNumber(numberStr?.toString() ?? "", validator);

export const validWindow = (window: undefined | number | string): boolean =>
	validNumberStr(window, is_valid_window);

export const validIndex = (index: undefined | number | string): boolean =>
	validNumberStr(index, is_valid_index);

export const validBoundary = (boundary: string): boolean =>
	validateNumber(boundary, is_valid_boundary);

export const validPercentageBoundary = (boundary: string): boolean =>
	validateNumber(boundary, is_valid_percentage_boundary);

export const validCdfBoundary = (boundary: string): boolean =>
	validateNumber(boundary, is_valid_cdf_boundary);

export const validIqrBoundary = (boundary: string): boolean =>
	validateNumber(boundary, is_valid_iqr_boundary);

export const validSampleSize = (sample_size: string): boolean =>
	validU32(sample_size) && validateNumber(sample_size, is_valid_sample_size);

export const validModel = (model: object): boolean => {
	if (!model || typeof model !== "object") {
		return false;
	}
	return is_valid_model(JSON.stringify(model));
};

// Bencher Plus
export const validPlanLevel = (planLevel: undefined | null | string): boolean =>
	validOptionString(planLevel, is_valid_plan_level);
