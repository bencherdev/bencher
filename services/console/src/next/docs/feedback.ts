import { BENCHER_GITHUB_URL, BENCHER_SITE_URL } from "../../util/ext";

/**
 * The docs feedback form, with the page at a path filled in. The form is
 * public, and a self-hosted server's own address is its readers' business, so
 * the page is always the one on Bencher Cloud. A path needs no escape in a
 * query, and as it is it compresses against the page's other addresses.
 */
export const reportHref = (path: string) =>
	`${BENCHER_GITHUB_URL}/issues/new?template=docs-feedback.yml&page=${BENCHER_SITE_URL}${path}`;
