interface Project {
	name: string;
	about: string;
	logo: string;
	slug: string;
	query: string;
}

const caseStudy = (project: string, slug: string) => {
	const notifyKind = "alert";
	const notifyText = `Learn more about continuous benchmarking for the ${project} project.`;
	const notifyTimeout = 2147483647;
	const notifyLinkUrl = `https://bencher.dev/learn/case-study/${slug}/`;
	const notifyLinkText = "Read the case study";
	return `notify_kind=${notifyKind}&notify_text=${encodeURIComponent(
		notifyText,
	)}&notify_timeout=${notifyTimeout}&notify_link_url=${encodeURIComponent(
		notifyLinkUrl,
	)}&notify_link_text=${encodeURIComponent(notifyLinkText)}`;
};

export const PROJECTS: Project[][] = [
	[
		{
			name: "Microsoft snmalloc",
			about: "Message passing based allocator",
			logo: "https://s3.amazonaws.com/public.bencher.dev/case-study/microsoft.png",
			slug: "snmalloc",
			query:
				"branches=dc041689-5eaf-4b70-b1c8-9da23594c030&testbeds=c7457113-7c66-42a7-ac72-ee4e74d9f300&benchmarks=e6fdc724-f1e4-477e-81eb-19185eaef02d,f99f94fb-805f-4338-a5ce-13d261f91afc,ea4ae10d-4a4a-4d91-98bd-8ecc1e1b4019,84fe4262-37d8-4b28-a619-c1fdaab2ee75,32bb2365-d33d-44a9-adcd-83ced5986807&measures=44c8d1f2-5a3e-4573-bc7d-79f80461103c&window=92d",
		},
		{
			name: "Google Sedpack",
			about: "Scalable and efficient data packing for ML models",
			logo: "https://s3.us-east-1.amazonaws.com/public.bencher.dev/case-study/google.svg",
			slug: "sedpack",
			query:
				"branches=e27f4617-5c19-4a91-a3f5-ca006bde2dd8&testbeds=c83cc96a-a3b8-4c8e-88d3-d86c49caa12e&benchmarks=2fed029b-b64d-40ac-9d37-e4582ac6ad6b,7c8dfdfe-cc70-4928-8d09-841d7864984b&measures=37d645e6-8e9a-4731-8f16-28f12c22bd1c&metrics=value&window=92d",
		},
		{
			name: "GitLab Git",
			about: "Git is a fast, scalable, distributed revision control system",
			logo: "https://s3.us-east-1.amazonaws.com/public.bencher.dev/case-study/gitlab.svg",
			slug: "git",
			query:
				"branches=595859eb-071c-48e9-97cf-195e0a3d6ed1&testbeds=02dcb8ad-6873-494c-aabc-9a6237601308&benchmarks=196480c8-64d1-4768-a3e2-ac3c5f75a26e,b422ed57-2b09-474b-a85f-2d71ba7ca46b&measures=63dafffb-98c4-4c27-ba43-7112cae627fc&metrics=value&window=92d",
		},
	],
	[
		{
			name: "conda",
			about: "A system-level, binary package and environment manager",
			logo: "https://s3.us-east-1.amazonaws.com/public.bencher.dev/case-study/conda.svg",
			slug: "conda-tdj8rt90",
			query:
				"branches=67634f05-6858-4e0b-8c77-9222afaa78a3&testbeds=01a1e563-8c17-748a-8912-97748f982142&benchmarks=01a23216-0863-7028-8c4c-c86af6f1cabc&parameters={%22subcommand%22:%22update%22}&measures=d40e34c0-83a2-4f3e-926c-3f5870705694&metrics=median&window=92d",
		},
		{
			name: "Firezone",
			about: "Blazing-fast remote access",
			logo: "https://s3.us-east-1.amazonaws.com/public.bencher.dev/case-study/firezone.svg",
			slug: "firezone-1l75jv1z",
			query:
				"branches=455d0566-7315-404c-93e1-877e2732cc97&testbeds=01a13d1e-48ae-7870-9912-8656d6d2b1fc&benchmarks=01a16165-7169-7b41-b848-4902327ec089,01a16165-7168-7d62-bc7a-488a0b617954,01a16165-7168-7d62-bc7a-485d561885e6,01a16165-7166-78b2-9f63-8e5e6daf098f,01a16165-7167-7b23-9d7f-61fee82b3f81,01a16165-7168-7d62-bc7a-48bbd7fc27ff,01a16165-7169-7b41-b848-493de28f1f45,01a16165-7165-7f70-b1df-4b721a451daf&measures=a777fd3c-5f6c-4884-82e8-39cd8b2d30f1&metrics=value&window=92d&x_axis=version",
		},
		{
			name: "pnpm",
			about: "Fast, disk space efficient package manager",
			logo: "https://s3.us-east-1.amazonaws.com/public.bencher.dev/case-study/pnpm.svg",
			slug: "pnpm",
			query:
				"branches=b06c9054-8025-4f4d-973a-36e92a38ba01&testbeds=b58edc2c-31ef-4847-8a0c-abedae7cf793&benchmarks=d9e5dbb5-fb8b-42b4-b5bd-6c3afc491616,5dea358b-796f-4493-a4c5-ad5b05cfda50,cbb1df50-ee25-4018-9aa3-9dd41b4d125f&measures=d54343e2-b40b-4dec-a120-2fc6cb336362&metrics=value&window=92d",
		},
	],
	[
		{
			name: "Servo",
			about:
				"The embeddable, independent, memory-safe, modular, parallel web rendering engine",
			logo: "https://s3.us-east-1.amazonaws.com/public.bencher.dev/case-study/servo-tlf.svg",
			slug: "servo",
			query:
				"branches=52e1e9bb-959c-4171-a53d-e06bd694a6c1&testbeds=c3d5c9b3-4004-43fc-a0b2-48301886d64c,d5e49dbe-b866-453a-b6ac-1cc2c452b846&benchmarks=0df0380f-9809-45bc-b525-b6ad9d5fbe91,96786491-a97f-47f8-8b7b-2efaa45e0bd1,f7c6adb5-e702-42bc-902c-d2154b1e2428,6670b179-423d-4b8c-8881-9fe31efb5be2&measures=e71c685b-9ce9-4abc-a55d-a1de2ffe04fb&metrics=value&window=92d",
		},
		{
			name: "Rustls",
			about: "A modern TLS library written in Rust",
			logo: "https://s3.amazonaws.com/public.bencher.dev/case-study/rustls.png",
			slug: "rustls-821705769",
			query: `key=true&reports_per_page=8&branches_per_page=8&testbeds_per_page=8&benchmarks_per_page=8&reports_page=1&branches_page=1&testbeds_page=1&benchmarks_page=1&clear=true&tab=branches&measures=013468de-9c37-4605-b363-aebbbf63268d&branches=28fae530-2b53-4482-acd4-47e16030d54f&testbeds=62ed31c3-8a58-479c-b828-52521ed67bee&benchmarks=bd25f73c-b2b9-4188-91b4-f632287c0a1b%2C8d443816-7a23-40a1-a54c-59de911eb517%2C42edb37f-ca91-4984-8835-445514575c85&start_time=1704067200000&${caseStudy(
				"Rustls",
				"rustls",
			)}`,
		},
		{
			name: "Carbon",
			about:
				"Carbon Language's main repository: documents, design, implementation, and related tools",
			logo: "https://avatars.githubusercontent.com/u/63681715?v=4",
			slug: "carbon-lang",
			query:
				"branches=01a1f1c1-5ac5-7237-800c-11f77869bd91&testbeds=01a1b486-d430-721d-8797-417f182de8d8&benchmarks=01a20b1e-377b-7565-9884-b68ef463c8b0&parameters={%22lang%22:%22carbon%22}&measures=01a1b486-c760-7143-a858-17658369f67c&window=92d",
		},
	],
];
