// Both memories are read by inline scripts before any module loads, so their
// keys and shapes are a contract with `ShellPaint.astro`, `Landing.astro`, and
// the docs' `paint.ts`.

type Storage = Pick<globalThis.Storage, "getItem" | "setItem" | "removeItem">;

/** Each project's BMF version by slug, in the order the console last loaded them. */
export const VERSION_KEY = "BENCHER_BMF_VERSIONS";

export type BmfVersion = 0 | 1;

export const rememberedVersion = (
	storage: Pick<Storage, "getItem">,
	slug: string,
): BmfVersion | undefined => {
	const version = readJson(storage, VERSION_KEY)?.[slug];
	return version === 0 || version === 1 ? version : undefined;
};

export const rememberVersion = (
	storage: Storage,
	slug: string,
	version: BmfVersion,
) => {
	const versions = readJson(storage, VERSION_KEY) ?? {};
	write(storage, VERSION_KEY, recent(versions, slug, version));
};

/** Every remembered project's slug, the most recently loaded first. */
export const recentSlugs = (storage: Pick<Storage, "getItem">) =>
	Object.keys(readJson(storage, VERSION_KEY) ?? {}).reverse();

export const forgetVersion = (storage: Storage, slug: string) => {
	const versions = readJson(storage, VERSION_KEY) ?? {};
	delete versions[slug];
	write(storage, VERSION_KEY, versions);
};

/** What the shell shows for a project, so a returning reader's first paint has it. */
export const SHELL_KEY = "BENCHER_CONSOLE_SHELL";

export interface ShellMemory {
	organization: string;
	organizationUuid: string;
	name: string;
	alerts: number;
	/** Whether the reader is a member of the project, as the docs' samples ask before they name it. */
	member: boolean;
}

type ShellRecord = {
	reader: string;
	projects: Record<string, ShellMemory>;
};

export const readShell = (
	storage: Pick<Storage, "getItem">,
	reader: string,
	slug: string,
): ShellMemory | undefined => {
	const record = readJson(storage, SHELL_KEY) as ShellRecord | undefined;
	return record?.reader === reader ? record.projects?.[slug] : undefined;
};

export const rememberShell = (
	storage: Storage,
	reader: string,
	slug: string,
	shell: ShellMemory,
) => {
	const record = readJson(storage, SHELL_KEY) as ShellRecord | undefined;
	const projects = record?.reader === reader ? (record.projects ?? {}) : {};
	write(storage, SHELL_KEY, {
		reader,
		projects: recent(projects, slug, shell),
	});
};

/** The classic console's memory of the organization the reader last chose. */
export const CLASSIC_ORGANIZATION = "BENCHER_ORGANIZATION";

/** The earlier console kept the signed-in user and its token under this key. */
export const CLASSIC_USER = "BENCHER_USER";

/** Forget the reader and all this browser remembers for them, for whoever signs in next. */
export const forgetReader = (storage: Pick<Storage, "removeItem">) => {
	// The hint (`READER_KEY`) by value: an import of its key would load the reader's module with
	// every page's memory.
	for (const key of [
		"BENCHER_READER",
		CLASSIC_ORGANIZATION,
		CLASSIC_USER,
		SHELL_KEY,
		VERSION_KEY,
	]) {
		storage.removeItem(key);
	}
};

const RECENT_PROJECTS = 32;

/** The most recent projects, with `slug` just seen. */
const recent = <T>(projects: Record<string, T>, slug: string, value: T) => {
	const copy = { ...projects };
	// Insertion order is recency: the project just seen moves to the end.
	delete copy[slug];
	copy[slug] = value;
	return Object.fromEntries(Object.entries(copy).slice(-RECENT_PROJECTS));
};

// A browser can refuse storage; the consoles then work without their memory.
export const write = (
	storage: Pick<Storage, "setItem">,
	key: string,
	value: unknown,
) => {
	try {
		storage.setItem(key, JSON.stringify(value));
	} catch {
		// Nothing is remembered, and nothing else changes.
	}
};

export const readJson = (
	storage: Pick<Storage, "getItem">,
	key: string,
): Record<string, unknown> | undefined => {
	try {
		const value = JSON.parse(storage.getItem(key) ?? "null");
		return value && typeof value === "object" ? value : undefined;
	} catch {
		return undefined;
	}
};
