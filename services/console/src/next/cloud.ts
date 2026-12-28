/** Whether this is Bencher Cloud, not a self-hosted server, as `Mount.astro` marks it. */
export const isBencherCloud = (page: Document = document) =>
	page.getElementById("console")?.dataset.cloud !== undefined;
