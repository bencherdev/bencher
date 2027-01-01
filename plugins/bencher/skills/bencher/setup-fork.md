# Set Up a Repository: from a Fork

Use this file when the person cannot push to the GitHub repository. Read [setup.md](./setup.md) first: "step 6 of setup.md" means the step there, with its table of values.

GitHub gives the job of a pull request from a fork no access. So Bencher checks nothing in this pull request. A maintainer merges it, and Bencher checks the next one, also from a fork.

If `ci.access` is `key`, or if it is `none` and the step `key` is there, stop. Somebody who can push to the repository has to store the key, so they have to do the setup. Tell the person.

Do steps 1 to 6 of setup.md, and never go to `setup-ci-runner.md`. In these steps, `origin` is the remote of the repository, and not the one of the person's fork. If the step `baseline` says that the merge makes the baseline, or if the image takes more than 15 minutes to build, write the image files of step 5 and leave step 6 out.

If `bare_metal` is `null`, or if the benchmarks cannot run on Bare Metal, leave steps 5 and 6 out. In step 7, write `base_benchmarks.yml` of your harness's page and the 2 workflows of https://bencher.dev/docs/guides/github-actions/#pull-requests-from-forks, and nothing else. Put in your slug, your benchmark command, and your options. Put your runner in `runs-on` of each job that runs the benchmarks, and in `--testbed`.

## 7. Write the Workflows

If `.github/workflows/bencher_baseline.yml` is there, run `git rm` on it. The second line is for a file that no commit has:

```bash
git rm --force --ignore-unmatch .github/workflows/bencher_baseline.yml
rm -f .github/workflows/bencher_baseline.yml
```

Write the 2 files of step 7 of setup.md. They run for the pull requests of people who can push.

Then write the 2 files of https://bencher.dev/docs/guides/github-actions/#forks-on-bare-metal. They run for the pull requests from forks, once they are on `main`:

- `.github/workflows/fork_pr_bare_metal_build.yml` builds the image with no access. Add `--file bencher.Dockerfile` to its `docker build`.
- `.github/workflows/fork_pr_bare_metal_track.yml` runs the image on Bare Metal. Put your project's slug in place of `project-abc4567-wxyz123456789`, and your `--adapter` and `--threshold-` options in place of the ones for Criterion.

## 8. Open the Pull Request

Run `git remote -v`. If a remote leads to the person's fork, use its name in place of `fork` below, and leave out `gh repo fork`. In place of `my-org/my-repo`, write the path of `repository.url`. In the first line, name only the files that you wrote, and your benchmarks:

```bash
git add bencher.Dockerfile bencher.Dockerfile.dockerignore .github/workflows/base_bare_metal_benchmarks.yml .github/workflows/pr_bare_metal_benchmarks.yml .github/workflows/fork_pr_bare_metal_build.yml .github/workflows/fork_pr_bare_metal_track.yml
git commit --message "Set up Bencher"
gh repo fork --remote --remote-name fork
git push --set-upstream fork bencher
gh repo set-default my-org/my-repo
gh pr create --fill
```

Without `gh`, ask the person to fork the repository on GitHub, and run `git remote add fork <address of the fork>` in place of `gh repo fork`. After the push, give them the link that it prints, and ask them to open the pull request.

Do not wait for a check of Bencher.

## 9. Hand Over

Give the person the link to the pull request. Say what was measured, and show the results of the baseline if there is one. Name each step that still waits for them.

Tell them that Bencher checks the next pull request, after a maintainer merges this one.
