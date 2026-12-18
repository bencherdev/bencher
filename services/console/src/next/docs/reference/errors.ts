import ERRORS from "../../../../../../lib/bencher_json/errors.json";
import { type Language, defaultLang } from "../../../i18n/ui";
import { langPath } from "../../../i18n/utils";
import {
	accessErrors,
	billingErrors,
	cliLabel,
	conflictErrors,
	invalidRequests,
	limitErrors,
	notFoundErrors,
	serverErrors,
} from "../labels";

/** An error code from the catalog the API and the CLI share. */
export interface ErrorEntry {
	code: string;
	raised_by: ("api" | "cli")[];
	/** The HTTP status of an API error; none for the CLI's own. */
	status: number | null;
	cause: string;
}

export const errorCodes = (): ErrorEntry[] => ERRORS.codes as ErrorEntry[];

/** The kinds of error in the order a reader meets them, each with the HTTP statuses it takes. */
const KINDS: readonly {
	id: string;
	label: (lang: Language) => string;
	statuses: readonly (number | null)[];
}[] = [
	{ id: "requests", label: invalidRequests, statuses: [400, 413, 416] },
	{ id: "access", label: accessErrors, statuses: [401, 403] },
	{ id: "billing", label: billingErrors, statuses: [402] },
	{ id: "not-found", label: notFoundErrors, statuses: [404, 410] },
	{ id: "conflicts", label: conflictErrors, statuses: [409, 423] },
	{ id: "limits", label: limitErrors, statuses: [429] },
	{ id: "server", label: serverErrors, statuses: [408, 500, 503] },
	{ id: "cli", label: cliLabel, statuses: [null] },
];

/** The codes by kind, each kind's in alphabetical order. */
export const errorKinds = () =>
	KINDS.map(({ id, label, statuses }) => ({
		id,
		label,
		codes: errorCodes()
			.filter(({ status }) => statuses.includes(status))
			.sort((a, b) => a.code.localeCompare(b.code)),
	}));

/** Each locale's fix for every code, written by hand, keyed by the code. */
const FIXES = import.meta.glob<Readonly<Record<string, string>>>(
	"../../../i18n/errors/*.json",
	{ eager: true, import: "default" },
);

export const fixesOf = (lang: Language) =>
	FIXES[`../../../i18n/errors/${lang}.json`];

/** A code's fix in the reader's locale, or in English. */
export const fixOf = (lang: Language, code: string): string | undefined =>
	fixesOf(lang)?.[code] ?? fixesOf(defaultLang)?.[code];

/** The error codes' own page, in a locale. */
export const errorsHref = (lang: Language = defaultLang) =>
	`/${langPath(lang)}docs/reference/errors/`;

/** A code's page, in a locale: the URL each error message carries. */
export const errorHref = (code: string, lang: Language = defaultLang) =>
	`${errorsHref(lang)}${code}/`;

const REASONS: Readonly<Record<number, string>> = {
	400: "Bad Request",
	401: "Unauthorized",
	402: "Payment Required",
	403: "Forbidden",
	404: "Not Found",
	408: "Request Timeout",
	409: "Conflict",
	410: "Gone",
	413: "Content Too Large",
	416: "Range Not Satisfiable",
	423: "Locked",
	429: "Too Many Requests",
	500: "Internal Server Error",
	503: "Service Unavailable",
};

/** An HTTP status with its reason phrase, such as `404 Not Found`. */
export const statusText = (status: number) =>
	REASONS[status] ? `${status} ${REASONS[status]}` : `${status}`;
