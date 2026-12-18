import type { Page } from "@playwright/test";
import type { JsonOrganization } from "../src/types/bencher";
import {
	createOrganization,
	createProject,
	readOrganization,
	unique,
} from "./api";
import { axeInBothThemes } from "./axe";
import {
	VERSION_KEY,
	crumb,
	expect,
	consolePath,
	seed,
	signedIn,
	test,
} from "./fixtures";

const { hashbrown } = seed.projects;

const generalPath = (organization: string) =>
	`/console/organizations/${organization}/settings`;
const heading = (page: Page) =>
	page.getByRole("heading", { level: 1, name: "General" });
const textbox = (page: Page, name: string) =>
	page.getByRole("textbox", { name });
const save = (page: Page) => page.getByRole("button", { name: "Save changes" });

test.use({ storageState: signedIn(seed.member) });

test.describe("General", () => {
	// Kills a rename that never reaches the API, and one the page forgets on a reload.
	test("a new name reaches the API and survives a reload", async ({
		page,
		request,
	}) => {
		const organization = await createOrganization(request);
		await page.goto(generalPath(organization.slug));
		const renamed = unique("Bagge Ranch");

		await textbox(page, "Name").fill(renamed);
		await save(page).click();

		await expect(page.getByRole("main").getByRole("status")).toHaveText(
			"Saved",
		);
		const read = (await (
			await readOrganization(request, organization.slug)
		).json()) as JsonOrganization;
		expect(read.name).toBe(renamed);
		await page.reload();
		await expect(textbox(page, "Name")).toHaveValue(renamed);
		await expect(crumb(page, renamed)).toBeVisible();
	});

	// Kills a slug change sent without the reader's confirmation, a page left
	// at a slug that no longer answers, and a move the reload undoes.
	test("a slug change confirms, then moves the page", async ({
		page,
		request,
	}) => {
		const organization = await createOrganization(request);
		await page.goto(generalPath(organization.slug));
		const slug = `${organization.slug}-x`;

		await textbox(page, "Slug").fill(slug);
		await save(page).click();
		const dialog = page.getByRole("alertdialog", {
			name: `Change the slug to ${slug}?`,
		});
		await expect(dialog).toContainText(
			"Every existing link to this organization breaks.",
		);
		expect((await readOrganization(request, slug)).status()).toBe(404);

		await dialog.getByRole("button", { name: "Change slug" }).click();

		await expect(page).toHaveURL(generalPath(slug));
		expect((await readOrganization(request, slug)).status()).toBe(200);
		await page.reload();
		await expect(textbox(page, "Slug")).toHaveValue(slug);
	});

	// Kills a confirmation that names none of the organization's projects, a
	// delete that never reaches the API, a reader left on the deleted
	// organization, and a deleted project the browser keeps as a landing.
	test("deleting an organization names its projects and lands on Organizations", async ({
		newContext,
		request,
	}) => {
		const organization = await createOrganization(request);
		const project = await createProject(request, {
			organization: organization.slug,
		});
		const page = await (
			await newContext({
				storageState: signedIn(seed.member, {
					[VERSION_KEY]: JSON.stringify({
						[hashbrown.slug]: 1,
						[project.slug]: 1,
					}),
				}),
			})
		).newPage();
		await page.goto(generalPath(organization.slug));

		await page
			.getByRole("region", { name: "Danger" })
			.getByRole("button", { name: "Delete organization" })
			.click();
		const dialog = page.getByRole("alertdialog", {
			name: `Delete ${organization.slug}?`,
		});
		await expect(dialog).toContainText(`${project.name} goes with it.`);
		const confirm = dialog.getByRole("button", { name: "Delete organization" });
		await expect(confirm).toBeDisabled();
		await dialog
			.getByRole("textbox", { name: `Type ${organization.slug} to confirm` })
			.fill(organization.slug);
		await confirm.click();

		await expect(page).toHaveURL(
			`/console/users/${seed.member.user.slug}/organizations`,
		);
		expect((await readOrganization(request, organization.slug)).status()).toBe(
			404,
		);
		const versions = JSON.parse(
			(await page.evaluate((key) => localStorage.getItem(key), VERSION_KEY)) ??
				"{}",
		);
		expect(versions).toEqual({ [hashbrown.slug]: 1 });
	});

	// Kills the classic path to an organization left with no page.
	test("the organization's root opens General", async ({ page }) => {
		await page.goto(`/console/organizations/${seed.organization.slug}`);
		await expect(page).toHaveURL(generalPath(seed.organization.slug));
		await expect(heading(page)).toBeVisible();
	});
});

test.describe("Projects", () => {
	const projectsPath = (organization: string) =>
		`/console/organizations/${organization}/projects`;
	const table = (page: Page) => page.getByRole("table", { name: "Projects" });

	// Kills the classic path sent to General, a project left out or leading
	// anywhere but its Runs, and a page titled for another section.
	test("lists a member's projects, each leading to its Runs", async ({
		page,
		request,
	}) => {
		const organization = await createOrganization(request);
		const project = await createProject(request, {
			organization: organization.slug,
		});
		await page.goto(projectsPath(organization.slug));

		await expect(page).toHaveURL(projectsPath(organization.slug));
		await expect(
			table(page).getByRole("link", { name: project.name }),
		).toHaveAttribute("href", `/console/projects/${project.slug}/`);
		await expect(page.getByText("1 project", { exact: true })).toBeVisible();
		await expect(page).toHaveTitle(`Projects | ${organization.name} | Bencher`);
	});

	// Kills a server admin who is not a member shown an empty list, or the
	// refusal a reader the API turns away gets.
	test("a server admin who is not a member reads them from the API", async ({
		newContext,
		request,
	}) => {
		const organization = await createOrganization(request);
		const project = await createProject(request, {
			organization: organization.slug,
		});
		const page = await (
			await newContext({ storageState: signedIn(seed.admin) })
		).newPage();
		await page.goto(projectsPath(organization.slug));

		await expect(
			table(page).getByRole("link", { name: project.name }),
		).toHaveAttribute("href", `/console/projects/${project.slug}/`);
		await expect(page.getByText("Organization not found")).toHaveCount(0);
	});

	// Kills a reader the API refuses shown a failure to retry.
	test("a reader who is not a member is told it is not found", async ({
		newContext,
	}) => {
		const page = await (
			await newContext({ storageState: signedIn(seed.outsider) })
		).newPage();
		await page.goto(projectsPath(seed.organization.slug));

		await expect(
			page.getByRole("main").getByText("Organization not found"),
		).toBeVisible();
		await expect(page.getByRole("button", { name: "Retry" })).toHaveCount(0);
	});
});

test.describe("from a project page", () => {
	// Kills a switcher footer that leads to another organization's settings, and a page titled for another section.
	test("the switcher's footer opens the organization's General", async ({
		page,
	}) => {
		await page.goto(consolePath(hashbrown.slug, "runs"));
		await crumb(page, `${seed.organization.name} / ${hashbrown.name}`).click();
		await page
			.getByRole("dialog", { name: "Switch project" })
			.getByRole("link", { name: "Settings" })
			.click();

		await expect(page).toHaveURL(generalPath(seed.organization.uuid));
		await expect(textbox(page, "Name")).toHaveValue(seed.organization.name);
		await expect(crumb(page, seed.organization.name)).toBeVisible();
		await expect(page).toHaveTitle(
			`General | ${seed.organization.name} | Bencher`,
		);
	});
});

test.describe("accessibility", () => {
	const path = generalPath(seed.organization.slug);
	const loaded = (page: Page) => () =>
		expect(textbox(page, "Name")).toHaveValue(seed.organization.name);

	// Kills contrast, names, and roles that fail axe in either theme.
	test("General passes axe in both themes", async ({ page }) => {
		await axeInBothThemes(page, path, loaded(page));
	});

	// Kills a list whose rows, links, or counts fail axe in either theme.
	test("Projects passes axe in both themes", async ({ page }) => {
		await axeInBothThemes(
			page,
			`/console/organizations/${seed.organization.slug}/projects`,
			() =>
				expect(
					page
						.getByRole("table", { name: "Projects" })
						.getByRole("link", { name: hashbrown.name }),
				).toBeVisible(),
		);
	});

	test.describe("for a reader the API refuses", () => {
		test.use({ storageState: signedIn(seed.outsider) });

		// Kills a page that draws nothing, or a failure to retry, for a reader
		// the API refuses, and a not found card that fails axe in either theme.
		for (const section of ["projects", "settings", "members", "billing"]) {
			test(`the not found card on ${section} passes axe in both themes`, async ({
				page,
			}) => {
				await axeInBothThemes(
					page,
					`/console/organizations/${seed.organization.slug}/${section}`,
					async () => {
						await expect(
							page.getByRole("main").getByText("Organization not found"),
						).toBeVisible();
						await expect(
							page.getByRole("button", { name: "Retry" }),
						).toHaveCount(0);
					},
				);
			});
		}
	});
});
