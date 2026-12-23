/** The API catalog's media type (RFC 9727): a linkset of the API's descriptions. */
export const API_CATALOG_TYPE =
	'application/linkset+json; profile="https://www.rfc-editor.org/info/rfc9727"';

/**
 * The API catalog (RFC 9727) at `/.well-known/api-catalog`: the Bencher API,
 * its OpenAPI description, and its docs.
 */
export const apiCatalog = ({
	origin,
	api,
}: {
	origin: string;
	api: string;
}) => ({
	linkset: [
		{
			anchor: `${origin}/.well-known/api-catalog`,
			item: [{ href: api }],
		},
		{
			anchor: api,
			"service-desc": [
				{
					href: `${origin}/download/openapi.json`,
					type: "application/vnd.oai.openapi+json",
				},
			],
			"service-doc": [{ href: `${origin}/docs/api/`, type: "text/html" }],
		},
	],
});
