---
name: merge
description: >-
  Merge requested changes in the hyblm/dictation repository into origin/trunk
  and verify publication. Invoke only when the user explicitly requests merging
  or landing changes, including /merge; not for review, preparation, passing
  checks, or installing this skill.
disable-model-invocation: true
metadata:
  delta-action: land
---

# Merge dictation changes

## Scope and authorization

This workflow applies only to `hyblm/dictation`, whose publication remote is
`origin` (`git@github.com:hyblm/dictation.git`) and destination is `trunk`.
Verify these facts at execution time; stop on a mismatch rather than publishing
to an inferred destination. Never publish through the `local` remote.

An explicit merge request, including `/merge`, authorizes carrying out this
workflow. Proceed without asking for the same permission again. Review requests,
successful checks, and skill installation are not merge requests. Ask only about
genuine blockers, ambiguous scope, or decisions not covered here.

## Preflight and preparation

1. Read current applicable `AGENT.md`/`AGENTS.md`, contribution policies,
   submission templates, and CI definitions. At installation the repository
   had no contribution policy, CI workflow, PR template, or merge script.
   Do not treat that observation as a permanent exemption. Honor any applicable
   signing, contributor agreement, authorship, review, documentation, changelog,
   or submission requirements, including their conditions and exceptions.
   Act only on unmet requirements; obtain human-authored text if policy requires
   it rather than substituting generated text approved by a human.
2. Inspect Git status, staged and unstaged diffs, untracked files, current
   branch, commits ahead of the destination, remotes, and any in-progress Git
   operation. Establish the exact requested scope. Preserve unrelated staged,
   unstaged, and untracked work. Do not automatically stash, discard, or commit
   unrelated files. If safe isolation is not possible, stop and ask.
3. Fetch `origin` and inspect the current `origin/trunk`. Use existing suitable
   commits or prepare commits from the requested changes, explicitly staging
   only intended paths or hunks. Use concise descriptive commit messages,
   consistent with the existing history; there is no established issue-prefix
   convention. Respect current signing requirements. Use non-interactive Git
   commands, with `GIT_EDITOR=true` on commands that could open an editor.
4. The repository owner has confirmed that `trunk` has no branch protection
   and does not plan to enable it. Rely on that explicit project policy:
   do not query GitHub branch protection, rulesets, or push permissions as
   a prerequisite. Do not require `gh` or a GitHub API token to merge.
   Use Git's normal authenticated fetch and push operations; a rejected push
   remains a blocker, not permission to bypass restrictions. Never expose
   credential values or install tools without permission.

## Integration and conflicts

Prefer a normal, non-force push that fast-forwards `origin/trunk`. For a
divergent source history, integrate the fetched destination into the source
without rewriting shared commits, then validate the combined result. Do not
reset the destination or force-push. If destination rules demand a PR, reviews,
merge queue, or a different merge method, stop and explain the required
workflow instead of bypassing it or silently choosing a new publication path.

Resolve merge conflicts automatically when the intended result is clear.
Preserve unrelated work and both sides' intended behavior. Pause for the user
when intent is ambiguous, resolution would be unsafe, or unrelated changes
cannot be protected. Report the conflict and that the changes have not merged.
Do not continue past unresolved conflicts. Rerun verification after resolution.

## Verification

Use the final integrated tree, not an earlier source revision.

- For Rust source, dependency, lockfile, or build changes, require:

  ```sh
  cargo fmt --all --check
  cargo test --locked --all-targets
  ```

  Sources: `Cargo.toml` defines the Rust 2024 package and dependencies;
  `src/main.rs` and `src/bin/cleanup.rs`, when present, are Cargo binary
  targets; `src/main.rs` contains unit tests. These are standard Cargo
  invocations, not repository wrappers: the installed `cargo fmt --help`
  confirms `--all` and `--check`, and `cargo test --help` confirms `--locked`
  and `--all-targets`. Recheck support if tools change. `--locked` prevents
  silently changing dependency resolution during verification.
- For documentation-only or skill-only changes, inspect the content,
  references, formatting, and applicable configuration/frontmatter instead
  of compiling unchanged Rust. Run `git diff --check` for the requested
  changes. If a documentation change changes a technical claim or command,
  verify it against its current implementation or supported tool arguments.
- Use a Rust toolchain supporting the manifest's edition and current locked
  dependencies; `Cargo.toml` does not pin a minimum Rust version or nightly.
  Do not infer a nightly requirement from the local installation. Native
  audio and inference dependencies may require C/C++, CMake, pkg-config,
  ALSA development files on Linux, and Clang/libclang. Diagnose actual build
  failures rather than installing packages or changing the lockfile to get
  past them. Missing prerequisites are blockers, not passing checks.
- The README's bare `cargo run` examples are not reliable verification when
  multiple binaries exist. Do not use interactive microphone capture as an
  unattended check. For changes needing audio/model validation, use only
  available, appropriate non-sensitive fixtures and models, or obtain the
  needed user validation. Do not silently download models or claim runtime
  transcription was tested when only unit tests ran.
- Inspect current in-repository CI and contribution requirements, without
  querying GitHub protection settings. Do not invent required remote checks
  or reviews based on inaccessible API settings. Every required local and
  remote check established by repository policy or explicit user instructions
  must have passed for the exact changes being published, and every applicable
  required review must be satisfied.
  Pending, failing, missing, stale, or unverifiable checks are blockers.
  A representative local run does not replace required remote checks.
  If required remote checks cannot run under this direct-push workflow,
  stop and explain that a verified submission workflow is needed.
- Formatting failures must not trigger broad unrelated reformatting. Fix only
  in-scope issues where appropriate, or report the blocker. Do not bypass
  failing checks even if they appear pre-existing.

## Publish and confirm

1. Review the final diff and commits for scope, accidental secrets, unrelated
   work, and completed requirements. Record the validated commit ID.
2. Fetch the destination again immediately before publication. If it advanced,
   integrate the new destination safely and rerun all affected checks on the
   resulting version; do not reuse results for a different tree.
3. With all requirements satisfied, publish the validated commit using
   `git push origin HEAD:refs/heads/trunk` from the prepared source branch.
   Never add force flags. Treat rejection as a blocker or a destination race
   requiring fresh integration and verification, not permission to override.
4. Fetch `origin/trunk` and verify that the published commit is present in its
   history. If another writer advanced it after publication, confirm ancestry
   instead of requiring tip equality. Confirm the requested changes reached
   the intended repository and branch and inspect final working-tree status.
   Preserve unrelated work and avoid automatic branch deletion or destructive
   cleanup.
5. Report the destination, published commit, checks actually performed, and
   any limitations. Preparing commits, publishing only a feature branch, or
   starting checks is not completion. If blocked at any point, explicitly
   state that the changes have not merged and identify the blocker.
