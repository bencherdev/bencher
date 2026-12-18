import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";

const CONSOLE = fileURLToPath(new URL("../", import.meta.url));
const REPO = join(CONSOLE, "../../");

/** Each file outside the console that its sources import, from the repository's root. */
const outside = () =>
	readdirSync(join(CONSOLE, "src"), { recursive: true })
		.map(String)
		.filter(
			(file) => /\.(?:ts|tsx|astro|mdx)$/.test(file) && !/\.test\./.test(file),
		)
		.flatMap((file) => {
			const path = join(CONSOLE, "src", file);
			return [
				...readFileSync(path, "utf8").matchAll(
					/(?:from|import)\s*\(?\s*"(\.\.\/[^"?]+)/g,
				),
			].map(([, target = ""]) =>
				relative(REPO, join(dirname(path), target))
					.split("\\")
					.join("/"),
			);
		})
		.filter(
			(path) =>
				!path.startsWith("services/console/") && existsSync(join(REPO, path)),
		);

/** Whether a path is one of `roots`, or in one. */
const within = (roots: string[], path: string) =>
	roots.some((root) => path === root || path.startsWith(`${root}/`));

// Kills a page that reads a file which the self-hosted console's image does not
// copy, or which its ignore file hides, so the image does not build.
test("the console's image copies every file its sources import", () => {
	const copied = [
		...readFileSync(join(CONSOLE, "Dockerfile"), "utf8").matchAll(
			/^COPY (?:--from=\S+ )?\S+ \/usr\/src\/bencher\/(\S+)$/gm,
		),
	].map(([, path = ""]) => path);
	const allowed = [
		...readFileSync(join(CONSOLE, "Dockerfile.dockerignore"), "utf8").matchAll(
			/^!(\S+?)\/?$/gm,
		),
	].map(([, path = ""]) => path);
	const imports = [...new Set(outside())];
	expect(imports.length).toBeGreaterThan(0);
	expect(imports.filter((path) => !within(copied, path))).toEqual([]);
	expect(imports.filter((path) => !within(allowed, path))).toEqual([]);
});
