import { subscribe } from "node:diagnostics_channel";
import { existsSync } from "node:fs";
import type { IncomingMessage, ServerResponse } from "node:http";
import { join } from "node:path";
import site from "../../../site";
import { canonicalLink } from "./build/paths.mjs";
import { clientDir } from "./search/searchRuntime";

// A Markdown twin's canonical link on Node, as `_headers` sends it on Bencher
// Cloud (`build/discovery.mjs`). The Node adapter sends a static file with no
// hook of its own, so the header is set as each request arrives.
const client = clientDir();

subscribe("http.server.request.start", (message) => {
	const { request, response } = message as {
		request: IncomingMessage;
		response: ServerResponse;
	};
	const [path = ""] = (request.url ?? "").split("?");
	const link = canonicalLink(path, site.site);
	// An old twin's path redirects, so only a file has the header.
	if (link && client && existsSync(join(client, path))) {
		response.setHeader("Link", link);
	}
});
