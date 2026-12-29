---
name: release-notes
description: Draft the CHANGELOG.md section of a new rextile version from what changed since the last tag, for the user to edit.
argument-hint: VERSION
disable-model-invocation: true
---

Draft the notes for version $ARGUMENTS. The user edits them before the release, so leave them
uncommitted. Without a version, suggest one from what changed and ask.

## Find what changed

1. `git fetch --tags`, then `git describe --tags --abbrev=0 main` gives the last release. Without a
   tag, say so and stop: the first notes are written by hand.
2. Read every commit since: `git log --reverse TAG..@-` (jj's `@-`: `jj log -r 'TAG..@-'`).
3. Read the diffs too, not only the messages. These show best what users notice:
   - `docs/`, besides rewording
   - `docs/config.schema.json`: settings added, removed or with another default
   - `docs/types/`: the JSON that bars and scripts read
   - `docs/commands.md`
   - `share/`: the key binding helpers, the DUX shell plugin and the systemd unit
   - `nix/modules/`: options
4. When a commit doesn't say what a user would see, read its code. Don't guess.

## Write the section

Put it in `CHANGELOG.md`, above the last version's. `dev release` and cargo-dist look for this
heading:

```markdown
## 0.2.0

- **Breaking:** what changed, and what to do about it
- What is new
- What is fixed
```

- Only what someone who uses rextile would notice. Leave out tests, CI, refactoring, and fixes of
  bugs that no release had.
- One line each, in plain words: what they can do now, or what no longer goes wrong. Name the
  command, setting or key.
- Breaking changes first, then what is new, then fixes. No other headings.
- No introduction, no summary, no praise, no emoji.
- Several commits for one change are one line.
- Write as the sections already there do: the user has edited those.

If the section is there already, the user may have edited it: add what is missing, and leave their
lines alone.

## Then tell the user

- What you left out that they might want, a line each.
- Anything you weren't sure of.
- Next: edit the section, then run `dev release VERSION`. Don't run it for them.
