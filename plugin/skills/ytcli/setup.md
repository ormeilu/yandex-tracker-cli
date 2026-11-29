# Profiles, several organisations, CI, permissions

## Getting the binary

This skill is documentation; the CLI is a separate program. However the skill
arrived, the binary still has to be installed:

```bash
uvx --from yandex-tracker-cli ytcli --help    # run it without installing
uv tool install yandex-tracker-cli            # keep it
cargo install yandex-tracker-cli              # with a Rust toolchain
```

Or a prebuilt binary for Linux, macOS or Windows, x86-64 or arm64, from
[Releases](https://github.com/ormeilu/yandex-tracker-cli/releases).

`uvx ytcli` will not work: `uvx` looks for an executable named after the
package, and `ytcli` as a package name belongs to somebody else. The package is
`yandex-tracker-cli` on both PyPI and crates.io; the command it installs is
`ytcli`.

## Two words that are not the same thing

An **account** is a login: one identity, one token, in the OS keychain. It says
*who you are*. A **profile** is one organisation seen through one account, plus
the defaults for working there — default queue, display settings, pinned fields.
It says *where you work, as whom*.

Neither contains the other. A person with an admin login and a personal login in
the same organisation has two accounts; the same account seeing a work and a
personal organisation gives two profiles. Log in once per account; every profile
naming it works from then on.

Profiles are what `--profile`, `YTCLI_PROFILE`, `.tracker.toml` and `work/PROJ-1`
select — an account is never selected directly, it is only how the chosen
profile gets its token. So the two are also removed separately:

- `ytcli auth logout --account NAME` forgets the credential; every profile using
  it stops working until the next login, and none of them are deleted.
- `ytcli auth remove NAME --yes` deletes the profile — organisation and defaults
  — and leaves the account and its token alone.

Undoing a login completely takes both.

Signing in needs nothing registered. In a terminal, `ytcli auth login` offers a
browser sign-in with a short code. Without one — as an agent — run
`ytcli auth login --device --account NAME --org-id ID`, show the user the URL and
code it prints, and wait: it returns once they confirm. `ytcli auth refresh`
renews a signed-in token; changing what a token may do is another `auth login`.

```bash
ytcli auth status        # every profile: identity, org, queues, projects, your open issues, Wiki access
ytcli auth status --brief --active-only
ytcli auth list          # accounts and profiles, and whether a token is stored
```

A profile can carry a note saying which organisation it is:

```bash
ytcli auth edit work --description "production — customer data"
```

Where it is set, the note rides along on the `→ profile=… org=…` line every
command prints, which is what tells you what a write is about to touch.

`auth edit` changes anything else about an existing profile too — `--name` to
rename it (`default_profile` follows), `--org-id`, `--org-kind`, `--account`,
`--queue`. It is a local edit: no token is read and no request is made, so a
profile can be corrected while its credentials are broken. What you do not pass
is not touched, and nothing is verified — `ytcli auth status --active-only`
after changing an organisation id.

`auth remove NAME --yes` deletes a profile. `--dry-run` says what would go; the
command refuses without `--yes`, because display settings and pinned fields live
only in that file and a later login does not restore them. If it was the default
profile, `default_profile` is dropped rather than pointed at another
organisation. **Do not run it unasked** — it writes to the user's config.

**When a profile's note is missing or says nothing** — `work2`, `default`,
`test` — offer to write one, and say why: it is the only part of
`→ profile=… org=…` a person can read, and it is what stands between a comment
meant for the sandbox and the customers' queue. Propose the text from what you
can see (`ytcli auth status --brief` names the organisation and who the token
belongs to) and let the user approve it. Do not run `auth edit` unasked: it
writes to their config file.

## Which profile is in play

Highest wins:

1. `--profile NAME`
2. `YTCLI_PROFILE`
3. `.tracker.toml` in the working directory or above it
4. the configured default

`auth status` reports which of these the answer came from, so "it used the wrong
organisation" is a question with an answer rather than a guess.

**In a repository**, commit a `.tracker.toml` naming the profile. An agent handed
that directory and nothing else then reaches the right organisation with no
setup.

## Logging in

`ytcli auth login` is interactive: it offers a sign-in in the browser first,
and pasting a token second, taken the way a password prompt takes one.

**The one sign-in you may start is `--device`, and it is the one to offer
first.** The [organisation id](https://tracker.yandex.ru/admin/orgs) is the only
thing you really need from the user: the account name is a local label, so
propose `default` — which is what the interactive wizard offers too — and only
ask for one when they already keep several logins. Then run it and let it wait:

```bash
ytcli auth login --device --account NAME --org-id ID      # --read-only for reading alone
```

It prints a short code and a URL, waits, and returns by itself once the user
has confirmed the code — in any browser, on any machine, which is why this works
over SSH and from a sandbox. The token goes to the keychain without passing
through you. Show them the code and the URL as they are; the code lives about
five minutes, and a fresh run always issues a new one.

**"Set this up for me" means install, then sign in, in one go.** Install the
binary (their choice of installer), confirm `ytcli --version`, and go straight
to the command above with the code in front of them. Do not pause after the
install to ask whether they would like to sign in now, and do not start by
explaining how to register an OAuth application: registering one is the
fallback for builds and organisations that cannot use the code flow, and
leading with it is what the code flow exists to spare people.

`this build has no OAuth application to sign in with` is that fallback
announcing itself: the build carries no application, so the code flow is not
available at all. Say that, and that the remaining route is `ytcli auth login`
**without** `--device`, run by them, pasting a token they fetched themselves —
`ytcli auth login --help` prints the steps.

**Never ask for a token in the conversation, and never paste one.** Outside a
terminal, without `--device`, the command reads a token from stdin, which is
what CI uses — that is for them, not for you.

A token that stops working may only need `ytcli auth refresh`, which renews a
signed-in token from the keychain with nothing asked of anyone. A token that
lacks a permission — the Wiki's, say — needs a new sign-in instead.

## CI and containers

```bash
export YTCLI_TOKEN=…      # checked before the keychain is opened at all
export YTCLI_ORG_ID=…
```

With `YTCLI_TOKEN` set, no keychain is touched, so a runner with no Secret
Service and no Keychain is not a problem. Without it, there is no plaintext
fallback: tokens live in the OS keychain or the command fails and says so.

There is no command that prints a stored token.

`YTCLI_TOKEN` is **not per account**: it is checked before the keychain and used
for whichever profile is in play, so with more than one profile configured it
makes them all the same identity. `ytcli auth status` marks each profile it read
that way with `(from YTCLI_TOKEN)` and warns once at the end. If two profiles
report the same person, that is the first thing to check — a shell that sources
`.env` on entering a directory sets it without anyone deciding to.

In a sandbox that is rebuilt per session — no keychain, nothing kept between
runs — `YTCLI_TOKEN` is the only mechanism there is. The user sets it in the
environment themselves. **Do not ask for a token in the conversation to put it
there**: a token in a transcript is a token to revoke, and an environment
variable set from a command line is visible to every process on the machine.

## Permission allowlists

The verb is the risk class, and no verb both reads and writes, so a static
allowlist is worth having. For Claude Code, in `.claude/settings.json`:

```json
{
  "permissions": {
    "allow": [
      "Bash(ytcli issue get:*)",
      "Bash(ytcli issue find:*)",
      "Bash(ytcli issue list:*)",
      "Bash(ytcli issue count:*)",
      "Bash(ytcli issue links:*)",
      "Bash(ytcli issue remotelinks:*)",
      "Bash(ytcli issue comments:*)",
      "Bash(ytcli issue changelog:*)",
      "Bash(ytcli queue list:*)",
      "Bash(ytcli queue get:*)",
      "Bash(ytcli queue fields:*)",
      "Bash(ytcli queue versions:*)",
      "Bash(ytcli queue tags:*)",
      "Bash(ytcli queue automation:*)",
      "Bash(ytcli queue access:*)",
      "Bash(ytcli bulk status:*)",
      "Bash(ytcli queue local-fields:*)",
      "Bash(ytcli worklog find:*)",
      "Bash(ytcli dict list:*)",
      "Bash(ytcli component list:*)",
      "Bash(ytcli link types:*)",
      "Bash(ytcli user list:*)",
      "Bash(ytcli user get:*)",
      "Bash(ytcli user find:*)",
      "Bash(ytcli field list:*)",
      "Bash(ytcli field get:*)",
      "Bash(ytcli template list:*)",
      "Bash(ytcli board list:*)",
      "Bash(ytcli board get:*)",
      "Bash(ytcli board sprints:*)",
      "Bash(ytcli sprint list:*)",
      "Bash(ytcli sprint get:*)",
      "Bash(ytcli project list:*)",
      "Bash(ytcli project get:*)",
      "Bash(ytcli portfolio list:*)",
      "Bash(ytcli portfolio get:*)",
      "Bash(ytcli portfolio contents:*)",
      "Bash(ytcli goal list:*)",
      "Bash(ytcli goal get:*)",
      "Bash(ytcli issue worklogs:*)",
      "Bash(ytcli issue checklist:*)",
      "Bash(ytcli issue timers:*)",
      "Bash(ytcli attachment list:*)",
      "Bash(ytcli attachment show:*)",
      "Bash(ytcli wiki get:*)",
      "Bash(ytcli wiki list:*)",
      "Bash(ytcli wiki find:*)",
      "Bash(ytcli wiki comments:*)",
      "Bash(ytcli wiki attachments:*)",
      "Bash(ytcli wiki grids:*)",
      "Bash(ytcli wiki grid:*)",
      "Bash(ytcli wiki resources:*)",
      "Bash(ytcli wiki access:*)",
      "Bash(ytcli wiki operation:*)",
      "Bash(ytcli auth status:*)",
      "Bash(ytcli auth list:*)",
      "Bash(ytcli cheatsheet:*)"
    ],
    "ask": [
      "Bash(ytcli portfolio place:*)",
      "Bash(ytcli project create:*)",
      "Bash(ytcli project update:*)",
      "Bash(ytcli project delete:*)",
      "Bash(ytcli portfolio create:*)",
      "Bash(ytcli portfolio update:*)",
      "Bash(ytcli portfolio delete:*)",
      "Bash(ytcli goal create:*)",
      "Bash(ytcli goal update:*)",
      "Bash(ytcli goal delete:*)",
      "Bash(ytcli project place:*)",
      "Bash(ytcli queue create:*)",
      "Bash(ytcli queue grant:*)",
      "Bash(ytcli queue revoke:*)",
      "Bash(ytcli issue create:*)",
      "Bash(ytcli issue update:*)",
      "Bash(ytcli issue comment:*)",
      "Bash(ytcli issue transition:*)",
      "Bash(ytcli issue move:*)",
      "Bash(ytcli wiki create:*)",
      "Bash(ytcli wiki update:*)",
      "Bash(ytcli wiki append:*)",
      "Bash(ytcli wiki delete:*)",
      "Bash(ytcli wiki restore:*)",
      "Bash(ytcli wiki comment:*)",
      "Bash(ytcli wiki delete-comment:*)",
      "Bash(ytcli wiki upload:*)",
      "Bash(ytcli wiki download:*)",
      "Bash(ytcli wiki delete-attachment:*)",
      "Bash(ytcli wiki clone:*)",
      "Bash(ytcli wiki clone-grid:*)",
      "Bash(ytcli wiki grant:*)",
      "Bash(ytcli wiki regrant:*)",
      "Bash(ytcli wiki revoke:*)",
      "Bash(ytcli wiki create-grid:*)",
      "Bash(ytcli wiki update-grid:*)",
      "Bash(ytcli wiki delete-grid:*)",
      "Bash(ytcli wiki rows-add:*)",
      "Bash(ytcli wiki rows-delete:*)",
      "Bash(ytcli wiki rows-move:*)",
      "Bash(ytcli wiki columns-add:*)",
      "Bash(ytcli wiki columns-delete:*)",
      "Bash(ytcli wiki columns-move:*)",
      "Bash(ytcli wiki cells-set:*)",
      "Bash(ytcli issue worklog:*)",
      "Bash(ytcli issue check:*)",
      "Bash(ytcli issue timer:*)",
      "Bash(ytcli issue link:*)",
      "Bash(ytcli attachment upload:*)",
      "Bash(ytcli attachment delete:*)",
      "Bash(ytcli auth login:*)",
      "Bash(ytcli auth use:*)",
      "Bash(ytcli auth edit:*)",
      "Bash(ytcli auth logout:*)",
      "Bash(ytcli auth remove:*)"
    ]
  }
}
```

Reading then stops prompting, and anything that changes someone else's Tracker
still asks. This is data you install, not something the plugin does to you: a
plugin cannot grant itself permissions, and one that could should not.
