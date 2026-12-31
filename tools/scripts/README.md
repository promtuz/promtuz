# Release tools

## Android

`release-android.zsh` builds both ABIs, signs the APKs and manifests, uploads them,
verifies the live files, and announces the release. `debug` builds are debuggable;
`release` builds are not. `--channel both` publishes one versionCode to both channels.

Release notes are drafted from the `Notes:` trailers on the commits since the last
release and published as a signed `notes-<versionCode>.md` beside the APK. The app
shows combined notes between the installed and offered builds, skipping releases
without notes. It also retains notes for the last installed update and offers a
release history, with downloaded notes available offline. A new major or minor version makes the update
required. See **Release notes** below.

The build uses the signing vault at `~/.promtuz-vault` (`PZ_VAULT` overrides it).
Announcements also need Python 3 and an FCM service-account JSON for the app's
Firebase project. Keep that file outside the checkout:

```sh
export GOOGLE_APPLICATION_CREDENTIALS="$HOME/.config/promtuz/fcm-service-account.json"
zsh tools/scripts/release-android.zsh --channel release
```

The credential needs permission to send FCM messages. An existing gateway service
account for the same Firebase project can be used. The Android app never receives
this credential. Check the configuration without building or sending anything:

```sh
python3 tools/scripts/notify-android.py --check-credentials
```

Useful modes:

```sh
# Inspect the plan without network access, a vault, or an Android SDK.
zsh tools/scripts/release-android.zsh --channel both --dry-run

# Build and keep signed files in android/app/build/release-staging.
zsh tools/scripts/release-android.zsh --no-publish

# Publish with a notes file you wrote yourself, skipping the draft.
zsh tools/scripts/release-android.zsh --channel release --notes ~/notes/0.5.0.md

# Publish with no notes at all.
zsh tools/scripts/release-android.zsh --channel release --no-notes

# Publish without sending a release announcement.
zsh tools/scripts/release-android.zsh --channel release --no-notify

# Retry an announcement for the current live release without rebuilding.
zsh tools/scripts/release-android.zsh --channel release --notify-only
```

The release remains published if an announcement fails; the script exits with code
2 and prints the retry command. Retrying is safe: clients remember the last version
shown per channel. `--notify-only` checks both ABIs and verifies manifests against
the public key pinned in this checkout's core before sending anything.

Announcements are normal-priority FCM data messages to `promtuz-updates-debug` or
`promtuz-updates-release`. Clients fetch the signed manifest themselves, offer only
installable versions, and reuse one quiet notification. Delivery can be delayed;
a daily background check and the existing foreground check remain available.
Users can disable the **App updates** category in Android's notification settings.
Clients need the release-notification implementation installed before they can
receive these announcements.

`PZ_UPDATE_URL`, `PZ_PUBLISH_HOST`, and `PZ_PUBLISH_ROOT` override the release host
defaults. `--dry-run` does not reserve a versionCode; the real release chooses a code
above the local and published versions. Commit the resulting Gradle version bump
after publishing, and tag it: the tag is how the next release finds where this one
ended. The script prints the exact command when it finishes.

## Release notes

Write the note when you make the change, as a `Notes:` trailer on the commit:

```
feat(android): receive shared text and media from other apps

Notes: Send text, photos and files to Promtuz straight from any other app.
```

A trailer is one line. Wrap a long one by indenting the continuation, and it folds
back together when it is collected.

Only the commits that change something a person can see need one. At release the
script collects every trailer since the last release, turns them into bullets, and
opens the draft in `$EDITOR` for you to group and cut before the build starts.
Saving publishes it; emptying the file publishes without notes.

The last release is found by tag, falling back to the newest `chore: release`
commit when a tag is missing. Tag each release and the boundary stays exact.

`--notes FILE` skips the draft and uses a file you wrote yourself. `--no-notes`
skips notes for this release entirely. Either way the script writes the
`# <version> - <date>` first line, so never put a version number or a date in the
file, and keep it under 64 KB.

Publication also signs a `notes-index.json` listing all retained note version codes
in each channel/ABI directory. Clients use it to collect every release in a version
jump, without the former ten-release limit. Older servers without an index fall
back to scanning at most 200 build numbers. Individual notes still need a valid
signature; index or note failures never prevent an otherwise valid update.

The Updates screen combines notes under their existing headings and removes exact
repeats. It keeps the previous-to-current installed version range until the next
installation, separately from any available update. Release history shows each
version and date. Cached notes and install tracking stay on the device, outside
account backups. The first build with install tracking shows its own release notes;
previously installed versions cannot be reconstructed retroactively.

### What the app renders

The renderer is deliberately small. It reads the file line by line, trims each
line, and drops the blank ones.

| Write | You get |
| --- | --- |
| `### Calls` | A section heading. Every `#` depth looks the same, so use one level. |
| `- Audio calls` | A bullet. `* ` works too. |
| Any other line | A paragraph. |
| `**no direct path**` | Bold. |

Nothing else is Markdown. Links, italics, code spans, block quotes, numbered lists
and horizontal rules all reach the screen as their literal characters, the brackets
and the URL of `[text](url)` included.

Two consequences are worth remembering:

- **One paragraph per line.** Every source line is its own block, so a sentence
  wrapped across two lines arrives as two paragraphs. Let the lines run long.
- **No nesting.** Indentation is trimmed away, so an indented bullet becomes an
  ordinary one. Use a heading where you want a sub-list.

Blank lines cost nothing and do not change the spacing, so use them to keep the
file readable.

### Writing them

A trailer is read by someone deciding whether to install, not by whoever maintains
the code. Write it as the line you want them to see, not as a summary of the diff.
The same judgement applies again in the editor, where you see the release whole and
can drop, merge and reorder what the draft collected.

Do:

- Group the entries under a few headings that name an area: Calls, Media, Fixes.
- Say what the person can now do, in their words, one line each.
- Lead with the change that matters most and keep the list short.
- Describe the net change from the previous published release, folding all
  intermediate commits into that result.
- Say what a fix means for them, not what was wrong in the code.

Don't:

- Don't repeat the commit subject in its trailer. If the subject already says it
  well enough for a stranger, it is probably too technical for this list.
- Don't carry a `feat(android):` prefix into a note.
- Don't list refactors, build changes, dependency bumps or test work. Anything
  with no visible effect is better left out than padded in.
- Don't name files, functions, modules or protocol versions.
- Don't credit contributors with `@handles` or point at issue numbers. Neither
  one renders, and both read as noise to everyone else.
- Don't give a line to a bug that never reached a published build. Check whether
  the last release actually had it; if it did not, the fix belongs to whichever
  feature introduced it.
- Don't promise anything this build does not ship.

### Example

Of these commits, four carry a trailer and two do not:

```
feat(requests): let people who aren't contacts message you
    Notes: People who aren't in your contacts can now message you. Their chats
      wait in Message requests until you accept, delete or block them. Choose
      who can message you in Settings > Privacy.
feat(android): add per-recipient message receipt details
    Notes: Long-press a message you sent and choose Message info to see each
      recipient's delivery and read times.
fix(core): recover interrupted attachment transfers
    Notes: Interrupted file and video downloads reconnect and resume
      automatically after brief connection loss or network changes.
fix(core): allow attachment transfers between unpaired group members
    Notes: Download files and videos shared in groups even when the sender is
      not in your contacts.
feat(skills): publish personal rounded stroke icon skill
chore(design): add outlined QR code icon sources
```

The icon sources and the authoring skill change nothing anyone can see, so they
say nothing. The four that remain arrive as a flat list, and the editing pass is
where they become a release:

```markdown
### Message requests
- People who aren't in your contacts can now message you. Their chats wait in Message requests until you accept, delete or block them.
- Choose who can message you in Settings > Privacy.

### Downloads
- Interrupted file and video downloads now reconnect and resume on their own.
- Files shared in a group download even when you have not added the sender.

### Messages
- Long-press a message you sent and choose Message info for each recipient's delivery and read times.
```

Three things happened there. One trailer held two separate ideas and became two
bullets. Two unrelated commits about transfers turned out to be one thing from the
outside, Downloads, and lost the wording that only means something to whoever
wrote them. Nothing gained a heading it did not need.

## Desktop updates

The Mac app updates itself from our own server, not from GitHub. Raise `version` in `Cargo.toml`, commit, then:

```bash
# Build, sign and upload. Only people who chose "Get new versions early" get it.
tools/scripts/push-desktop.zsh

# The same build, for everyone.
tools/scripts/push-desktop.zsh --everyone

# Build and sign into target/push, and upload nothing.
tools/scripts/push-desktop.zsh --no-publish
```

It signs with the vault's update key. The app looks every half hour, and the next start brings the new version. One
that dies in its first minute is taken back, and that version isn't tried again: fix it under a higher number.

## Server packages

`publish-apt.zsh` builds and publishes the relay, resolver, and gateway Debian
packages. It accepts `--version`, `--channel`, `--no-publish`, and `--dry-run`.
Its publication does not send Android update notifications.

## GitHub release

`draft-github-release.zsh` mirrors a published release into a draft GitHub
release on its tag, the newest `v*` tag by default. It downloads the
release-channel APKs and checks them against their signed manifests, attaches
the daemon `.deb`s from `target/` only when they match what the apt repo serves,
adds the desktop files built into `target/` for that version,
and signs `SHA256SUMS` with your git signing key. The notes are the app's signed
release notes plus a downloads section; `--extra FILE` adds operator notes after
them. Review the draft on GitHub, then publish it with
`gh release edit <tag> --draft=false`.

Matching APKs in `android/app/build/outputs/apk/release/` are reused only when
their SHA-256 matches the verified published manifest. Otherwise downloads show
progress and fail after 30 seconds without receiving data. Reused and downloaded
APKs both undergo the same checksum and signing-certificate checks.
