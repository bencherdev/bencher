/** The categories, each a chip on the page. */
type Category =
	| "Cryptography"
	| "Databases"
	| "Developer Tools"
	| "Languages"
	| "Libraries"
	| "Networking"
	| "Science & ML"
	| "Web";

export interface Project {
	/** The project on Bencher. */
	slug: string;
	/** `owner/repo` on GitHub. */
	repository: string;
	category: Category;
	/** What the project is, where GitHub's description is about the repository. */
	description?: string;
	/** The plot's title: the project's own for a plot that it pinned. */
	title: string;
	/** The plot, as the public plot page's query, with a rolling window and named metrics. */
	query: string;
	picture: {
		/** In `pictures/`, 128 px square. */
		file: string;
		/** It has a clear background, so it stands on a light tile in both themes. */
		tile?: true;
	};
	/**
	 * What shows that the project runs Bencher, where the workflows in its
	 * repository do not: its runs alone, so it stays longer without one.
	 */
	evidence?: "runs";
}

/** The open source projects on Explore. */
export const PROJECTS: readonly Project[] = [
	{
		slug: "git",
		repository: "git/git",
		category: "Developer Tools",
		description: "Git is a fast, scalable, distributed revision control system",
		title: "Fetch many refs",
		query:
			"?branches=595859eb-071c-48e9-97cf-195e0a3d6ed1&testbeds=02dcb8ad-6873-494c-aabc-9a6237601308&benchmarks=196480c8-64d1-4768-a3e2-ac3c5f75a26e,b422ed57-2b09-474b-a85f-2d71ba7ca46b&measures=63dafffb-98c4-4c27-ba43-7112cae627fc&metrics=value&window=12w",
		picture: { file: "git.webp", tile: true },
		evidence: "runs",
	},
	{
		slug: "servo",
		repository: "servo/servo",
		category: "Web",
		title: "Speedometer Score",
		query:
			"?branches=52e1e9bb-959c-4171-a53d-e06bd694a6c1&testbeds=c3d5c9b3-4004-43fc-a0b2-48301886d64c,d5e49dbe-b866-453a-b6ac-1cc2c452b846&benchmarks=96786491-a97f-47f8-8b7b-2efaa45e0bd1,6670b179-423d-4b8c-8881-9fe31efb5be2&measures=e71c685b-9ce9-4abc-a55d-a1de2ffe04fb&metrics=value&window=12w",
		picture: { file: "servo.webp", tile: true },
	},
	{
		slug: "pnpm",
		repository: "pnpm/pnpm",
		category: "Developer Tools",
		title: "Fresh install time",
		query:
			"?branches=b06c9054-8025-4f4d-973a-36e92a38ba01&testbeds=b58edc2c-31ef-4847-8a0c-abedae7cf793&benchmarks=d9e5dbb5-fb8b-42b4-b5bd-6c3afc491616,5dea358b-796f-4493-a4c5-ad5b05cfda50,cbb1df50-ee25-4018-9aa3-9dd41b4d125f&measures=d54343e2-b40b-4dec-a120-2fc6cb336362&metrics=value&window=92d",
		picture: { file: "pnpm.webp", tile: true },
	},
	{
		slug: "carbon-lang",
		repository: "carbon-language/carbon-lang",
		category: "Languages",
		description:
			"Carbon Language's main repository: documents, design, implementation, and related tools.",
		title: "check/64k, Latency on nightly",
		query:
			"?branches=01a1f1c1-5ac5-7237-800c-11f77869bd91&testbeds=01a1b486-d430-721d-8797-417f182de8d8&benchmarks=01a20b1e-377b-7565-9884-b68ef463c8b0&parameters={%22lang%22:%22carbon%22}&measures=01a1b486-c760-7143-a858-17658369f67c&metrics=value&window=92d",
		picture: { file: "carbon-language.webp", tile: true },
	},
	{
		slug: "firezone-1l75jv1z",
		repository: "firezone/firezone",
		category: "Networking",
		title: "Throughput",
		query:
			"?branches=455d0566-7315-404c-93e1-877e2732cc97&testbeds=01a13d1e-48ae-7870-9912-8656d6d2b1fc&benchmarks=01a16165-7169-7b41-b848-4902327ec089,01a16165-7168-7d62-bc7a-488a0b617954,01a16165-7168-7d62-bc7a-485d561885e6,01a16165-7166-78b2-9f63-8e5e6daf098f,01a16165-7167-7b23-9d7f-61fee82b3f81,01a16165-7168-7d62-bc7a-48bbd7fc27ff,01a16165-7169-7b41-b848-493de28f1f45,01a16165-7165-7f70-b1df-4b721a451daf&measures=a777fd3c-5f6c-4884-82e8-39cd8b2d30f1&metrics=value&window=90d",
		picture: { file: "firezone.webp", tile: true },
	},
	{
		slug: "rustls-821705769",
		repository: "rustls/rustls",
		category: "Cryptography",
		title: "10 MB transfer time",
		query:
			"?branches=28fae530-2b53-4482-acd4-47e16030d54f&testbeds=62ed31c3-8a58-479c-b828-52521ed67bee&benchmarks=8b725b7b-2987-4ff6-b8e0-7add776b46cc,1acbca6b-715c-4238-b1c1-0f5f8b93e02f,046c2a6e-b313-42b9-b5a9-b0254f71bd4d&measures=013468de-9c37-4605-b363-aebbbf63268d&metrics=value&window=92d",
		picture: { file: "rustls.webp", tile: true },
		evidence: "runs",
	},
	{
		slug: "conda-tdj8rt90",
		repository: "conda/conda",
		category: "Developer Tools",
		title: "Update time by solver",
		query:
			"?branches=67634f05-6858-4e0b-8c77-9222afaa78a3&testbeds=01a1e563-8c17-748a-8912-97748f982142&benchmarks=01a23216-0863-7028-8c4c-c86af6f1cabc&parameters={%22subcommand%22:%22update%22}&measures=d40e34c0-83a2-4f3e-926c-3f5870705694&metrics=median&window=92d",
		picture: { file: "conda.webp", tile: true },
		evidence: "runs",
	},
	{
		slug: "libtorrent",
		repository: "arvidn/libtorrent",
		category: "Networking",
		title: "load_torrent",
		query:
			"?branches=7deae571-1e5e-4e6a-aa4c-252b0cbb6da1&testbeds=d7c3dbf8-239b-400a-971e-d133ef883ecf&benchmarks=7775121b-e356-4452-9fe0-5031900a633d,a4d5fc08-bb72-4f2e-b106-1dab5fb17970,766188e8-3da5-4608-9069-f0d54f4ece68&measures=01a21fbc-99f8-75a2-b4b5-a633db788eb7&metrics=value&window=92d",
		picture: { file: "arvidn.webp" },
	},
	{
		slug: "react-on-rails-t8a9ncxo",
		repository: "shakacode/react_on_rails",
		category: "Web",
		title: "Server-rendered page latency",
		query:
			"?branches=9667b573-c562-4850-b015-e33a11cd2e9e&testbeds=a8928288-287f-4f6d-8519-5a95b9fe6444&benchmarks=856be8b6-ce10-46c8-9aa5-c69ac2981179,8a5d305e-cfa8-4e31-b6bd-72d47eac32b2&measures=2ee6b552-7d5d-4ec1-988a-101f5fc5f354&metrics=value&window=6w",
		picture: { file: "shakacode.webp" },
	},
	{
		slug: "nickel",
		repository: "nickel-lang/nickel",
		category: "Languages",
		title: "Small program evaluation time",
		query:
			"?branches=51cee694-d6d7-4a12-9558-d17d65bbcefc&testbeds=66263ed0-9556-4385-9f30-26466ee26211&benchmarks=211bb66a-58f8-488b-97e4-7ea032870038,95048806-9bf2-49e4-88f2-dbcd66cbf68a,3f1710c5-ce75-4dfb-aadb-1435fed8a093,3cfaf19e-c9c5-4341-95cd-703456d0fc9f&measures=2b5b9371-696f-422d-b1a5-262ce8157b6b&metrics=value&window=92d",
		picture: { file: "nickel-lang.webp", tile: true },
	},
	{
		slug: "snmalloc",
		repository: "microsoft/snmalloc",
		category: "Libraries",
		title: "Time taken (longer benchmarks)",
		query:
			"?branches=dc041689-5eaf-4b70-b1c8-9da23594c030&testbeds=c7457113-7c66-42a7-ac72-ee4e74d9f300&benchmarks=e6fdc724-f1e4-477e-81eb-19185eaef02d,f99f94fb-805f-4338-a5ce-13d261f91afc,ea4ae10d-4a4a-4d91-98bd-8ecc1e1b4019,84fe4262-37d8-4b28-a619-c1fdaab2ee75,32bb2365-d33d-44a9-adcd-83ced5986807&measures=44c8d1f2-5a3e-4573-bc7d-79f80461103c&metrics=value&window=92d",
		picture: { file: "microsoft.webp", tile: true },
	},
	{
		slug: "pybamm",
		repository: "pybamm-team/PyBaMM",
		category: "Science & ML",
		title: "Cold solve time by model",
		query:
			"?branches=01a0626b-db4a-7ad1-bf87-624c7a88c0ee&testbeds=01a06263-912d-7a13-b8dd-f58e28c1c43d&benchmarks=01a135c4-0b1d-7a11-9ffb-4c042589c157,01a135c4-0b1a-7811-9290-bd0f90c13726,01a135c4-0ae8-7922-a0f1-f2893f777e88&measures=019fface-e9b3-7161-9c44-4dd03faad8d8&metrics=value&window=92d",
		picture: { file: "pybamm-team.webp", tile: true },
	},
	{
		slug: "pyquil",
		repository: "rigetti/pyquil",
		category: "Science & ML",
		title: "Benchmarks on Master branch",
		query:
			"?branches=22f9e938-2b6e-4691-91a3-a2b95aa4aa6c&testbeds=989597a6-e5f0-4a64-abc9-0c069cfdd73c&benchmarks=b7bc759f-c8bf-4d1a-bc11-8f4c6f0e384c,5bcf537a-65ae-4ebc-8d77-b160207d3eae&measures=0995d8a2-0850-45a8-9669-da59ec29392c&metrics=value&window=12w",
		picture: { file: "rigetti.webp", tile: true },
	},
	{
		slug: "slang",
		repository: "MikePopoloski/slang",
		category: "Languages",
		title: "Total Time",
		query:
			"?branches=61530e8e-bbaa-4f06-8fa2-36de2f8995bc&testbeds=ed03a467-055d-4d38-95a1-7d3dc1210226&benchmarks=293ff2f3-b388-48b3-8d98-040c057a6a32,ccda23b8-6ae2-4b5a-a63e-bcbbeda54445,70562f96-3a7a-4cc7-a9eb-ed57fb53e872,f6d77db6-e436-477a-8c12-9df60589b770,8e53c210-6f59-46c9-b0f3-8477ffce2f8b,284bce33-0c98-40c1-b8c4-a02709146c84,ec124bdf-f4ed-4ef4-8ea1-aad417ca9518,1cad33e7-4a7a-4499-b5ab-d80ef894c94f&measures=2a372ce8-86c6-48c1-b199-713d298c22f5&metrics=value&window=92d",
		picture: { file: "mikepopoloski.webp" },
	},
	{
		slug: "cot-sz6h20wh",
		repository: "cot-rs/cot",
		category: "Web",
		title: "Time for 50 requests",
		query:
			"?branches=03d0d1b7-1b0c-4105-84cc-f0b86890eaf2&testbeds=dbfa158b-d9d4-4d00-a39a-5dfa2dacebb0&benchmarks=1c06dc02-927e-4a77-aefc-dbcbab22b13a,7b131651-48b8-43b9-be81-236b809f7ce3,16b68456-e8ff-4c16-97a9-68a45945df16&measures=5e9979d1-6f1b-4c82-8f2d-6f8f54f72d81&metrics=value&window=92d",
		picture: { file: "cot-rs.webp" },
	},
	{
		slug: "ecal",
		repository: "eclipse-ecal/ecal",
		category: "Networking",
		title: "Send Config (Latency) 1 B",
		query:
			"?branches=be6ea439-e6ca-45c8-8d1f-a08ca0f71628&testbeds=f16ac932-12e3-40aa-a2f5-39fdbe930d88,c0f0af30-9e46-49bc-b351-223ff228fd77&benchmarks=54cc3826-76ac-4b50-b2f9-f2ffa9a45d5c,bc4b7f41-7427-49c2-9aaa-0ca1f1760c72,60221b85-2f49-4f22-a1b5-cedb1cab5f4b&measures=d65421a6-4b05-4cd5-93d8-51fb7b157761&metrics=value&window=12w",
		picture: { file: "eclipse-ecal.webp" },
	},
	{
		slug: "dial9-tokio-telemetry-tcvc9nfl",
		repository: "dial9-rs/dial9",
		category: "Developer Tools",
		title: "Instructions to record spans",
		query:
			"?branches=7cf2bc0b-bd85-4fac-af7a-d56eb096f965&testbeds=d9659885-a1b4-4303-9a19-8b33e8c9b0bd&benchmarks=01a14573-c149-7070-8821-1f70dfbb41a0,01a14573-c14d-7113-b5a1-0f11de982903,01a14573-c147-7b10-a36a-25423ff8fdd5&measures=d0b5df9c-bd7f-4316-a7dd-e794411346c6&metrics=value&window=92d",
		picture: { file: "dial9-rs.webp" },
	},
	{
		slug: "bms",
		repository: "makspll/bevy_mod_scripting",
		category: "Languages",
		title: "resource Lua54",
		query:
			"?branches=1d70a4e3-d416-43fc-91bd-4b1c8f9e9580&testbeds=467e8580-a67a-435e-a602-b167541f332c,f8aab940-27d2-4b52-93df-4518fe68abfb,be8ff546-31d3-40c4-aacc-763e5e8a09c4&benchmarks=0745ff36-8ed7-4507-b5cf-4cba53261a78,a0e7a1c0-4f6c-48b4-89ae-1c3edfa5206b&measures=6820b034-5163-4cdd-95f5-5640dd0ff298&metrics=value&metrics=lower_value&metrics=upper_value&window=92d",
		picture: { file: "makspll.webp" },
	},
	{
		slug: "vltpkg-monorepo",
		repository: "vltpkg/vltpkg",
		category: "Developer Tools",
		title: "Vue app install time",
		query:
			"?branches=22c3a082-2227-4a9f-b9aa-822a74b871ad&testbeds=40888019-90c7-4b76-9853-6d1810d7e051&benchmarks=2a80e048-baa4-4fcd-9c00-dab420abafe5,afb75292-7188-4fde-919e-5bc6abf00a2f,7f1d7186-593e-4d2f-a9b6-1eaacb42a5e7,5178888a-1f63-452b-a459-60eb5c5f9249&measures=a89fa145-21fd-436c-be18-5b8dee3628f3&metrics=value&window=92d",
		picture: { file: "vltpkg.webp" },
	},
	{
		slug: "poolifier",
		repository: "poolifier/poolifier",
		category: "Libraries",
		title: "poolifier",
		query:
			"?branches=977f91aa-2157-4e5b-a4dc-e1d8c3ece8af&testbeds=12203dc4-c6e4-439b-bb2b-a5d4e227e4f5&benchmarks=4a9b9b40-71ee-401c-bede-01c589be2976,c418c787-f0a0-461a-b46e-552acf38a7a8,33985354-c9fe-46c5-9d11-0d82ff0ca47c,0144c715-5230-4e33-8b59-f2c0a5671c96,210fa493-4c2a-47d3-b2f0-0a2709a850b9,4ca74aff-965c-4506-a750-551a509b75d7,79e16511-e7e8-4bfe-b6de-9a05f9998d21,7b0c061f-8de8-46ff-ab47-2dffaeb7ca89&measures=80a7772d-d5de-4ba8-b99d-90d2d90eed0c&metrics=value&window=10w",
		picture: { file: "poolifier.webp" },
	},
	{
		slug: "rasn",
		repository: "librasn/rasn",
		category: "Networking",
		title: "X.509 Crate Comparison (Decode)",
		query:
			"?branches=c9b3c665-0ad3-4093-8962-b642ffa52def&testbeds=eedc20e8-2c32-4c30-9a21-7ca07c316bbb&benchmarks=f986ea96-d048-41ad-bb6c-cfd4aac6e6a1,d214a614-b623-46af-a184-a31542b3d7aa,19733c04-c367-44da-84b3-d578b6527bab,c66bc1dd-1e56-4187-904b-8a79a3eb1d9c,797896c2-cbf2-494e-911c-62969cd1dee0&measures=99a28ff1-25dc-43f9-98c1-69c32d55e29b&metrics=value&window=12w",
		picture: { file: "librasn.webp", tile: true },
	},
	{
		slug: "lofty",
		repository: "Serial-ATA/lofty-rs",
		category: "Libraries",
		title: "Instructions to parse a file",
		query:
			"?branches=2e35af3f-1d4a-4a5e-b670-9273184bd322&testbeds=94b3a750-a8ab-46e1-a688-3dd679e0efd5&benchmarks=f20e71ff-bf9d-415c-9879-4be9045b32ad,83e97495-ffc9-44c2-b884-3e5821b10033,7a198455-9ad9-4228-96e4-b0de81448bdf&measures=32f93378-6c02-4b2e-8659-109d4dcc1b30&metrics=value&window=92d",
		picture: { file: "serial-ata.webp", tile: true },
	},
	{
		slug: "tstyche",
		repository: "tstyche/tstyche",
		category: "Developer Tools",
		title: "Cold cache type test time",
		query:
			"?branches=bb71a6e8-b196-4dda-915d-a2415a04f1d0&testbeds=8723a512-4671-4dcb-9781-4aeb5e98448e&benchmarks=bb0dd29a-adbe-489b-8668-828356dad0b3,d4442524-f031-4a21-844c-aef6f896f92a,5ec21f5e-2d04-4f55-a985-8e516bd563f4&measures=f26948b1-301c-45ef-8fff-0a7404f20112&metrics=value&window=92d",
		picture: { file: "tstyche.webp" },
	},
	{
		slug: "zxing-wasm",
		repository: "Sec-ant/zxing-wasm",
		category: "Libraries",
		title: "1080p QR code read time",
		query:
			"?branches=42629dff-9f91-4fb4-9292-e9159e39c936&testbeds=055dbcca-098c-4fbd-a6c8-d5bc7995d63d&benchmarks=79c334bf-795f-477a-bb26-c51aa5b72023,bb0f94b5-a7fc-4916-ab93-ef770897cac5,0b39da6f-4e72-48ba-a908-418b0373c9af&measures=e4b20ba5-24b0-4df9-b098-62bd1bb1bc8e&metrics=value&window=92d",
		picture: { file: "sec-ant.webp" },
	},
	{
		slug: "minigraf",
		repository: "project-minigraf/minigraf",
		category: "Databases",
		title: "Insert Latency",
		query:
			"?branches=3e928cc8-b02d-4ce4-9b4b-85fa8b3bec23&testbeds=4ea63737-9f02-4ea0-8058-13ed4f643b49&benchmarks=b9053afa-cd9d-4667-a789-93eae4f81b39,66574cd7-526e-4488-90ce-bb794e5dba62,102c3bd9-f458-438d-83ea-0096b6d868c4,edf1289b-411e-4a02-9321-ad53549afe0e,bf9df799-11fc-4052-af73-4a2f6d4ed1e6,233d2d28-4571-48e8-924a-bfd7ca3d3974,f30d2bfe-479e-4228-9cd7-bc5605132d4b,29430a8e-bd40-4883-9d7c-156fa8a9dcbd&measures=92472195-78d4-4ba0-ac1f-b575b6498171&metrics=value&window=12w",
		picture: { file: "project-minigraf.webp" },
	},
	{
		slug: "anndatar",
		repository: "scverse/anndataR",
		category: "Science & ML",
		title: "Convert time",
		query:
			"?branches=07851659-7409-4c9f-9c85-495120849043&testbeds=65a0ae2a-ccaf-4123-a916-46b78d23636c&benchmarks=515c3864-bb87-4b20-b314-c12f8ca92492,ae7b2fcc-1b03-4feb-b4a1-462b8c27a50b,4ce93a22-6998-4f00-a860-3f488f0dcac2,d157ec23-7d02-4ce0-9c6a-3718ba2b9c2f,3b98dc20-955f-4647-ba60-2bf1ec6e0b1e,9e44c305-a485-4c44-9343-1db6386b9a15,87e24d01-9b84-4b77-8aa0-4e4e602abdc4,c5de8533-7263-409e-b90e-571e99db5222&measures=bab1d77e-ccb0-4ca3-971d-1364908acb0e&metrics=value&window=12w",
		picture: { file: "scverse.webp", tile: true },
	},
	{
		slug: "guppylang-benchmarks",
		repository: "Quantinuum/guppylang",
		category: "Science & ML",
		title: "hugr nodes",
		query:
			"?branches=be2e982f-dbb7-4934-be23-b2eda0f8adce&testbeds=de44e636-44f7-47fe-9246-bc99e310fed0&benchmarks=c9b03443-7878-496f-b7a3-53f159052215,bc93f4b6-1d05-4575-ba5a-213e831d27c6,1ffa426d-d407-4ed7-a10e-5d0b7d4b3df3,91ec7b58-53f1-4335-8c68-a8733b0cb6cd&measures=495e95ce-8e70-4d7b-9533-9f17716a4730&metrics=value&window=92d",
		picture: { file: "quantinuum.webp", tile: true },
	},
	{
		slug: "pg-trickle",
		repository: "trickle-labs/pg-trickle",
		category: "Databases",
		title: "TPC-H delta SQL generation",
		query:
			"?branches=c9439f9a-8ad7-4ca9-8971-0d9f6620e176&testbeds=87731c19-06fe-43ba-9966-1040e2c4364c&benchmarks=01a0024c-e094-7e52-999c-50870a82b2ea,01a0024c-e088-7373-91b6-32aeaeea8dcb,01a0024c-e09e-7e80-84ec-89a1b650cc05,01a0024c-e092-7b92-b80c-c504acbfbe5f&measures=68563ac1-2ecc-485e-adef-af59ef920be1&metrics=value&window=92d",
		picture: { file: "trickle-labs.webp" },
	},
	{
		slug: "diffsol",
		repository: "martinjrobins/diffsol",
		category: "Science & ML",
		title: "bdf",
		query:
			"?branches=db0ff79a-6274-4438-aaa1-6dcf3fe674af&testbeds=ded43242-00c4-44f8-b232-c598526bd1fa&benchmarks=82fa5853-bfca-4426-8348-7426af61a49e,bc865ce2-80c5-4db6-8afb-dc1f056f8fc9,afe777ce-e5b7-47b4-9d4c-816fe96888e1,b64078e7-1ed9-4677-9985-b5d610de5f31&measures=17ee1e4e-3816-4c00-9835-5eb89066c222&metrics=value&window=12w",
		picture: { file: "martinjrobins.webp" },
	},
	{
		slug: "fandango-394f926-x0wdsa1zilqt3",
		repository: "fandango-fuzzer/fandango",
		category: "Developer Tools",
		title: "Hard Constraint",
		query:
			"?branches=46ead48c-f746-46a1-99bf-e31e247dc26d&testbeds=389f6c9f-855b-4dab-a819-ad47132aff0d&benchmarks=fc8a01a4-bbab-46b4-8b2a-8003a8c88931&measures=99270573-c04f-47ee-8d50-b2e699cb0aed&metrics=value&window=12w",
		picture: { file: "fandango-fuzzer.webp" },
	},
	{
		slug: "dbt-bouncer",
		repository: "godatadriven/dbt-bouncer",
		category: "Developer Tools",
		title: "Run time by phase",
		query:
			"?branches=19ffdfea-8e50-4368-bc55-62c6c8b24f64&testbeds=01a167c6-1d80-7d51-b111-8cde2bfaed4d&benchmarks=019f6a25-62db-7b61-bb4f-0d8be4f06e14,019f6a25-62dd-73d2-ba24-b586a928e37f,019f6a25-62e1-7db0-8a29-620e3bd0b772,019f6a25-62dc-7b51-9316-8ed8f8d4b7c5&measures=779d29c4-26b6-4164-a1ae-6d3b27682bb4&metrics=value&window=92d",
		picture: { file: "godatadriven.webp" },
	},
	{
		slug: "raft",
		repository: "cowsql/raft",
		category: "Databases",
		title: "Entry submit and write latency",
		query:
			"?branches=33ef1617-322b-454a-bf3f-b3d04e3c7558&testbeds=64e77684-ceb1-4eba-8e0b-f81f0864a608&benchmarks=58c2071b-67bc-421b-83f2-d896eb52b712,e35dfc29-bfef-432d-b167-060dbbfc42ab,5c3149ba-cfc8-41dd-93a4-5956036a714a&measures=76ecf81a-972d-4e1a-8e80-a052f2cbaf74&metrics=value&window=92d",
		picture: { file: "cowsql.webp" },
		evidence: "runs",
	},
	{
		slug: "hathor-core",
		repository: "HathorNetwork/hathor-core",
		category: "Cryptography",
		title: "Sync-V2 (20000 blocks)",
		query:
			"?branches=b005d355-626a-4b0c-9de6-5b224f6ce05b&testbeds=d0962b94-10a0-4f96-a9c9-aea342813d64&benchmarks=c6b1fe1f-518a-4fa2-ae2e-1724fd108e35&measures=1424bd2d-5c49-4f76-960f-3533342dd941&metrics=value&window=12w",
		picture: { file: "hathornetwork.webp" },
	},
	{
		slug: "21cmfast",
		repository: "21cmfast/21cmFAST",
		category: "Science & ML",
		title: "main run modes",
		query:
			"?branches=955551d8-8263-4ced-ac83-ca87ec481441&testbeds=9c5b075d-863e-44c0-8c66-886b3e8a0268&benchmarks=5b19ccef-a0fc-4c17-b711-830368910cc8,b632ccda-4e18-4989-aa9c-0c30fc040301,af724ccc-cc74-46af-95b2-43980c2bb4ce,ea9a01aa-4191-44ca-a7e0-f02dbf1f3cfd,e1f7eadb-40f0-480b-aa33-9c9fcd69dc1e&measures=4e7f618b-8f27-4fcc-b5ad-62b8b9744928&metrics=value&window=12w",
		picture: { file: "21cmfast.webp" },
	},
	{
		slug: "open-zaak-ed2ce35-z71n5gf8t4f40",
		repository: "open-zaak/open-zaak",
		category: "Web",
		title: "Main",
		query:
			"?branches=71889d7e-caf7-4a18-8cfa-b1dd14ec7f08&testbeds=30ebf507-0cb1-4ed7-a330-637dcef51be6&benchmarks=f896ef16-42ff-4618-a2fe-a6bb35b35fb8,ce1b1ee7-5f32-4b83-adfe-024d9dfd14b6,004d12f8-f5df-4d54-ab48-a0e989f8fe95,b3f920d0-081f-42fc-97be-49a955c24e90,89e5b8e9-c078-4c44-a08f-3e0ca98c263e&measures=20230dbf-0662-4b0b-bff0-090ab64b070a&metrics=value&window=12w",
		picture: { file: "open-zaak.webp", tile: true },
	},
	{
		slug: "sedpack",
		repository: "google/sedpack",
		category: "Science & ML",
		title: "Base benchmark GitHub",
		query:
			"?branches=e27f4617-5c19-4a91-a3f5-ca006bde2dd8&testbeds=c83cc96a-a3b8-4c8e-88d3-d86c49caa12e&benchmarks=2fed029b-b64d-40ac-9d37-e4582ac6ad6b,7c8dfdfe-cc70-4928-8d09-841d7864984b&measures=37d645e6-8e9a-4731-8f16-28f12c22bd1c&metrics=value&window=12w",
		picture: { file: "google.webp", tile: true },
	},
	{
		slug: "icon4py",
		repository: "C2SM/icon4py",
		category: "Science & ML",
		title: "Granules (icon_benchmark_global) [dace_gpu] v2",
		query:
			"?branches=119ef9d7-20ad-4dcc-8568-02c4f2346ead&testbeds=565a4607-8502-4561-b990-cb89bf1ae04e&benchmarks=f5bd20f3-bca0-42d7-be45-547af8f4c371,01a0b06b-88d9-7683-85b4-f6c1584baff0,ccfaa60d-2743-4bfc-9716-c6c8b388e996,01a0b06b-88da-7fa1-8e28-124173d72b00,7400b946-bfdd-4be7-8812-7c65c974496d,01a0b06b-88d7-7760-8a42-69d377b56027,4337b40e-6696-44ad-a253-c28dda3241aa,01a0b06b-88d8-7521-aaba-355d32c1f56e&measures=fd668f25-dee7-4693-8b49-0f15f3b0d1d2&metrics=value&window=12w",
		picture: { file: "c2sm.webp", tile: true },
		evidence: "runs",
	},
];
