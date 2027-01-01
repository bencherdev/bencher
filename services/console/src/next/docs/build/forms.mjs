// Each component module that a docs or learn page's MDX imports, by its path
// under `src/`. A twin writes each one's Markdown form in its place
// (`build/markdown.mjs`), and a test fails when a page uses one not listed.
export const COMPONENTS = [
	"components/adapter/BenchmarkHarness.astro",
	"components/adapter/BencherRun.astro",
	"components/adapter/SelectedAdapter.astro",
	"components/docs/DocsCallToAction.astro",
	"components/docs/InstallCli.astro",
	"components/docs/MermaidDiagram.astro",
	"components/docs/img/DocsImg.astro",
	"components/os/TerminalCommand.astro",
	"components/os/WindowsOnly.astro",
	"next/docs/SetupPrompt.astro",
	"next/docs/harnesses/HarnessTable.astro",
	"next/learn/LearnCta.astro",
];
