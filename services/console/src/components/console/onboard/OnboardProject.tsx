import * as Sentry from "@sentry/astro";
import axios from "axios";
import { new_slug } from "bencher_valid";
import {
	createEffect,
	createMemo,
	createResource,
	createSignal,
} from "solid-js";
import type {
	JsonNewProject,
	JsonOrganization,
	JsonProject,
	PlanLevel,
} from "../../../types/bencher";
import type { Reader } from "../../../next/reader";
import { authUser } from "../../../util/auth";
import { httpGet, httpPatch, httpPost } from "../../../util/http";
import { getOrganization, setOrganization } from "../../../util/organization";
import { useSearchParams } from "../../../util/url";
import {
	type InitValid,
	init_valid,
	validPlanLevel,
	validResourceName,
} from "../../../util/valid";
import { PLAN_PARAM, planParam } from "../../auth/auth";
import Field, { type FieldHandler } from "../../field/Field";
import FieldKind from "../../field/kind";
import CopyButton from "./CopyButton";
import OnboardSteps from "./OnboardSteps";
import { OnboardStep } from "./OnboardStepsInner";

/**
 * The first project at `path`, created from `data` when there is none. The
 * reader's tabs take turns, so 1 creates it and the others find it.
 */
const firstProject = async (
	path: string,
	data: JsonNewProject,
): Promise<JsonProject> => {
	const find = async (): Promise<undefined | JsonProject> =>
		(await httpGet(path)).data[0];
	const findOrCreate = async () => {
		const found = await find();
		if (found) {
			return found;
		}
		try {
			return (await httpPost(path, data)).data;
		} catch (error) {
			const conflict =
				axios.isAxiosError(error) && error.response?.status === 409;
			const created = conflict ? await find() : undefined;
			if (created) {
				return created;
			}
			throw error;
		}
	};
	// A page served over plain HTTP has no locks.
	return navigator.locks
		? await navigator.locks.request(path, findOrCreate)
		: await findOrCreate();
};

const OnboardProject = () => {
	const [bencher_valid] = createResource(init_valid);
	const user = authUser();
	const [searchParams, setSearchParams] = useSearchParams();

	const plan = createMemo(() => searchParams[PLAN_PARAM] as PlanLevel);

	createEffect(() => {
		if (!bencher_valid()) {
			return;
		}

		const initParams: Record<string, null | string> = {};
		if (!validPlanLevel(searchParams[PLAN_PARAM])) {
			initParams[PLAN_PARAM] = null;
		}
		if (Object.keys(initParams).length !== 0) {
			setSearchParams(initParams);
		}
	});

	const orgsFetcher = createMemo(() => {
		return {
			bencher_valid: bencher_valid(),
			reader: user,
		};
	});
	const getOrganizations = async (fetcher: {
		bencher_valid: InitValid;
		reader: undefined | Reader;
	}) => {
		const cachedOrganization = getOrganization();
		if (cachedOrganization) {
			return [cachedOrganization];
		}
		if (!fetcher.bencher_valid) {
			return;
		}
		if (!fetcher.reader) {
			return;
		}
		const path = "/v0/organizations";
		return await httpGet(path)
			.then((resp) => {
				return resp?.data;
			})
			.catch((error) => {
				console.error(error);
				Sentry.captureException(error);
				return;
			});
	};
	const [organizations] = createResource<
		undefined | JsonOrganization[],
		ReturnType<typeof orgsFetcher>
	>(orgsFetcher, getOrganizations);

	const organization = createMemo(() => {
		const orgs = organizations();
		if (Array.isArray(orgs) && (orgs?.length ?? 0) > 0) {
			const org = orgs?.[0] as JsonOrganization;
			if (orgs.length === 1) {
				setOrganization(org);
			}
			return org;
		}
		return undefined;
	});

	const projectsFetcher = createMemo(() => {
		return {
			bencher_valid: bencher_valid(),
			reader: user,
			organization: organization(),
		};
	});
	const getProjects = async (fetcher: {
		bencher_valid: InitValid;
		reader: undefined | Reader;
		organization: undefined | JsonOrganization;
	}) => {
		if (!fetcher.bencher_valid) {
			return;
		}
		if (!fetcher.reader || fetcher.organization === undefined) {
			return;
		}
		const path = `/v0/organizations/${fetcher.organization?.slug}/projects`;
		return await httpGet(path)
			.then((resp) => {
				return resp?.data;
			})
			.catch((error) => {
				console.error(error);
				Sentry.captureException(error);
				return;
			});
	};
	const [projects, { refetch: refetchProjects }] = createResource<
		undefined | JsonProject[],
		ReturnType<typeof projectsFetcher>
	>(projectsFetcher, getProjects);

	const organizationProject = createMemo(() => {
		const orgProjects = projects();
		return Array.isArray(orgProjects) && (orgProjects?.length ?? 0) > 0
			? (orgProjects?.[0] as JsonProject)
			: undefined;
	});

	const projectFetcher = createMemo(() => {
		return {
			bencher_valid: bencher_valid(),
			reader: user,
			organization: organization(),
			projects: projects(),
			project: organizationProject(),
		};
	});
	const getProject = async (fetcher: {
		bencher_valid: InitValid;
		reader: undefined | Reader;
		organization: undefined | JsonOrganization;
		projects: undefined | JsonProject[];
		project: undefined | JsonProject;
	}) => {
		if (!fetcher.bencher_valid) {
			return;
		}
		if (
			!fetcher.reader ||
			fetcher.organization === undefined ||
			fetcher.projects === undefined
		) {
			return;
		}
		if (fetcher.project) {
			return fetcher.project;
		}
		const path = `/v0/organizations/${fetcher.organization?.slug}/projects`;
		const data: JsonNewProject = {
			name: `${user?.name}'s project`,
		};
		return await firstProject(path, data).catch((error) => {
			console.error(error);
			Sentry.captureException(error);
			return undefined;
		});
	};
	const [project] = createResource<
		undefined | JsonProject,
		ReturnType<typeof projectFetcher>
	>(projectFetcher, getProject);

	const [renameProject, setRenameProject] = createSignal<null | string>(null);
	const [renameValid, setRenameValid] = createSignal<null | boolean>(null);
	const [submitting, setSubmitting] = createSignal(false);

	const isSendable = (): boolean =>
		!submitting() &&
		renameProject() !== project()?.name &&
		(renameValid() ?? false);

	const handleField: FieldHandler = (_key, value, valid) => {
		setRenameProject(value as string);
		setRenameValid(valid as boolean);
	};

	const updateProjectFetcher = createMemo(() => {
		return {
			bencher_valid: bencher_valid(),
			reader: user,
			project: project(),
			renameProject: renameProject(),
			renameValid: renameValid(),
			submitting: submitting(),
		};
	});
	const updateProject = async (fetcher: {
		bencher_valid: InitValid;
		reader: undefined | Reader;
		project: undefined | JsonProject;
		renameProject: null | string;
		renameValid: null | boolean;
		submitting: boolean;
	}) => {
		if (!fetcher.submitting || !fetcher.bencher_valid) {
			setSubmitting(false);
			return undefined;
		}
		if (
			!fetcher.reader ||
			fetcher.project === undefined ||
			fetcher.renameProject === null ||
			fetcher.renameValid === null ||
			fetcher.renameValid === false
		) {
			setSubmitting(false);
			return null;
		}
		const path = `/v0/projects/${fetcher.project?.slug}`;
		const data = {
			name: fetcher.renameProject,
			slug: new_slug(fetcher.renameProject),
		};
		return await httpPatch(path, data)
			.then((resp) => {
				setSubmitting(false);
				refetchProjects();
				return resp?.data;
			})
			.catch((error) => {
				setSubmitting(false);
				console.error(error);
				Sentry.captureException(error);
				return;
			});
	};
	const [_updatedProject] = createResource<
		undefined | JsonProject,
		ReturnType<typeof updateProjectFetcher>
	>(updateProjectFetcher, updateProject);

	return (
		<>
			<OnboardSteps step={OnboardStep.PROJECT} plan={plan} />

			<section class="section">
				<div class="container">
					<div class="columns is-centered">
						<div class="column is-half">
							<div class="content has-text-centered">
								<h1 class="title is-1">Name your first project</h1>
								<h2 class="subtitle is-4">
									Pick a name for your project. You can always change it later.
								</h2>
								<form
									onSubmit={(e) => {
										e.preventDefault();
										setSubmitting(true);
									}}
								>
									<Field
										kind={FieldKind.INPUT}
										fieldKey="name"
										value={renameProject() ?? project()?.name ?? ""}
										valid={renameValid()}
										config={{
											label: "Project Name",
											type: "text",
											placeholder: project()?.name ?? "Project Name",
											icon: "fas fa-project-diagram",
											help: "Must be non-empty string",
											validate: validResourceName,
										}}
										handleField={handleField}
									/>
									<button
										type="button"
										class="button is-primary is-fullwidth"
										title="Save project name"
										disabled={!isSendable()}
										onMouseDown={(e) => {
											e.preventDefault();
											setSubmitting(true);
										}}
									>
										Save Project Name
									</button>
								</form>
								<br />
								<figure class="frame">
									<h3 class="title is-5">This is your project slug</h3>
									<pre data-language="plaintext">
										<code>
											<div class="code">{project()?.slug}</div>
										</code>
									</pre>
									<CopyButton text={project()?.slug ?? ""} />
								</figure>
								<br />
								<br />

								<a
									class="button is-primary is-fullwidth"
									href={`/console/onboard/key${planParam(plan())}`}
								>
									<span class="icon-text">
										<span>Next Step</span>
										<span class="icon">
											<i class="fas fa-chevron-right" />
										</span>
									</span>
								</a>
							</div>
						</div>
					</div>
				</div>
			</section>
		</>
	);
};

export default OnboardProject;
