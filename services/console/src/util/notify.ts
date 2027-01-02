export const NOTIFY_KIND_PARAM = "notify_kind";
export const NOTIFY_TEXT_PARAM = "notify_text";

export const forwardParams = (
	pathname: string,
	keepParams: null | string[],
	setParams: null | [string, string][],
) => {
	if (
		(keepParams === null && setParams === null) ||
		(keepParams?.length === 0 && setParams?.length === 0)
	) {
		return pathname;
	}

	const searchParams = new URLSearchParams();
	const currentParams = new URLSearchParams(window.location.search);

	if (Array.isArray(keepParams)) {
		for (const [key, value] of currentParams.entries()) {
			// console.log(`FOUND ${key} ${value}`);
			if (keepParams?.includes(key)) {
				// console.log(`KEEP ${key} ${value}`);
				searchParams.set(key, value);
			}
		}
	}

	// console.log(`SET PARAMS ${set_params}`);
	if (Array.isArray(setParams)) {
		for (const [key, value] of setParams) {
			// console.log(`SET ${key} ${value}`);
			searchParams.set(key, value);
		}
	}

	const params_str = searchParams.toString();
	// console.log(`${href}?${params_str}`);
	if (params_str.length === 0) {
		return pathname;
	}
	// console.log(params_str);
	return `${pathname}?${params_str}`;
};
