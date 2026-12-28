import { QueryClientProvider } from "@tanstack/solid-query";
import { render } from "solid-js/web";
import { afterEach, expect, test } from "vitest";
import { page, userEvent } from "vitest/browser";
import { createQueryClient } from "../cache";
import { ProjectContext } from "../project";
import DimensionFilters from "./DimensionFilters";
import { fakeApi } from "./testing";

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	document.body.replaceChildren();
});

// Kills a menu that sends a longer text than the API takes, to the active or to the archived list.
test("each menu cuts a pasted text to what the API takes", async () => {
	const { api, requests } = fakeApi(() => ({ data: [] }));
	dispose = render(
		() => (
			<QueryClientProvider client={createQueryClient()}>
				<ProjectContext.Provider value={{ api, slug: () => "hashbrown" }}>
					<DimensionFilters
						values={{}}
						names={{}}
						archived
						onPick={() => {}}
						clearable={false}
						onClear={() => {}}
					/>
				</ProjectContext.Provider>
			</QueryClientProvider>
		),
		document.body,
	);
	for (const [filter, dimension] of [
		["branch", "branches"],
		["testbed", "testbeds"],
		["measure", "measures"],
	] as const) {
		await page.getByRole("button", { name: `${filter} any` }).click();
		await page.getByRole("searchbox").fill("a".repeat(2000));
		await expect
			.poll(() =>
				requests
					.filter(({ pathname }) => pathname.endsWith(`/${dimension}`))
					.slice(-2)
					.map(({ searchParams }) => [
						searchParams.get("archived"),
						searchParams.get("search")?.length,
					]),
			)
			.toEqual([
				[null, 1024],
				["true", 1024],
			]);
		await userEvent.keyboard("{Escape}");
	}
});
