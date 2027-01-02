# ai-dev

An agent proposes blocks of code for live sessions (bash, remote iex, psql, mysql),
you approve the run in the web UI, and you decide whether the agent may read the output.

Sessions are tmux sessions on a private tmux server (`tmux -L ai-dev`), so you can attach from a terminal.
A block ends at a unique marker the tool types after your code; the typed marker never contains
itself, so the terminal echo cannot end a block early. A block that shows no marker within its session's
block seconds (120 by default, set on the session's page and kept in its folder) fails; with block seconds empty
it runs until its marker, an Interrupt, or the end of its session.

## Run

```
nix develop
echo some-token > agent_token
AI_DEV_AGENT_TOKEN_FILE=$PWD/agent_token AI_DEV_ORIGIN=http://localhost:7471 ai-dev serve
ai-dev enroll    # one-time code to enroll your passkey at /enroll
```

Settings, all environment variables: `AI_DEV_HOME` (default `~/.local/share/ai-dev`),
`AI_DEV_LISTEN` (default `127.0.0.1:7471`), `AI_DEV_ORIGIN` (the address the browser uses; the passkey is bound
to its host, so use one origin only: the tailnet address, not a second `.localhost` name),
`AI_DEV_AGENT_TOKEN_FILE` (default `$AI_DEV_HOME/agent_token`), `AI_DEV_TMUX_SOCKET` (default `ai-dev`).

Links from chat open with your existing session cookie (`SameSite=Lax`). If you need to sign in or
enroll a passkey, the browser returns to the original local path and query.

Every page answers with a content security policy: scripts run from ai-dev's own files only, and no
other page can show ai-dev in a frame. A write is refused with 403 when the browser says it came from
another site, another app on the same domain included; a program that sends neither `Sec-Fetch-Site`
nor `Origin` is taken as before. `/mcp` takes no login cookie and gets neither: its token guards it.
`ai-dev serve` and `ai-dev pinentry` leave no core dump and cannot be attached with a debugger; the stock
pinentry that `--otherwise` runs is as it was.

New sessions run your login shell with `-l`, so tools and their auth plugins resolve as in your terminal.

The NixOS module (`services.ai-dev`) writes a random agent token once under `/var/lib/ai-dev` and installs a
0400 copy for `user` and for `agentUser` (default `llm`); the user unit reads its own copy.

## Sessions

A saved session is the folder `$AI_DEV_HOME/sessions/<name>/`, read again each time it is listed or started:

- `type` holds `bash`, `iex`, `psql` or `mysql`
- `start` holds the start command; missing or empty, the session runs your login shell
- `setup` holds one setup command per line, typed after the start command
- `block_seconds` holds how many seconds a block may run, or `none` for no limit; missing, the limit is 120

The Sessions page lists them under their count and a `+ New session` link, with nothing to edit: a row shows the
state, the name, the type, the run and read policies and one action, start, or stop and `Terminal ↗`.
With no session it says so and links to New session.

The name opens the session's page, `/sessions/<name>`: its state and policies, the `tmux attach` line and
`Terminal ↗` while it runs, its folder and buttons, start or stop, the settings with Save, copy and, set apart,
delete. Save writes `start`, `setup` and `block_seconds` when they changed and delete removes the folder with its
buttons. Save, start and stop return to the session's page and delete to the list. A block seconds value that is
not a whole number above 0 is not saved: the page comes back with what you typed and the rule under the field.

New session, `/new-session`, holds the form; Create writes `type`, `start` and `setup` and opens the new session's
page. Copy opens it filled in with the session's type, start and setup, so only the name is left to type.

Make `sessions/` a link into a Git checkout to keep sessions there; a folder added by Git shows up on the next page
load. A change to `type`, `start` or `setup` reaches a running session at its next start, one to `block_seconds` at
the next block you run. A folder with no `type`, another word in it or in `block_seconds`, a name outside a-z,
0-9, `-` and `_`, or a file ai-dev cannot read is listed with its reason and no action, and its page offers only delete.

Run and read policies, idle minutes and the profile are never in the folder: ai-dev keeps them in `state.json` by
session name. A new folder asks to run and to read until you change it on the session's page, so a merged
folder never runs blocks on its own. At start ai-dev drops the settings of a name with no folder. Block seconds an
older ai-dev kept in `state.json` move into the folder then, unless it has a `block_seconds` file.

## Agents

Connect to `/mcp` with the agent bearer token. Use `list_sessions()` to choose a saved session, then
`list_variables(session)` to check its profile. A session whose folder cannot start refuses blocks with its reason.

`propose_block(agent, session, code, name, description, why)` returns a link to share with the owner.
`agent` is a label. Any caller with the token can ask about agent blocks by name.
`read_block(name, wait_seconds)` waits for the run and read decision for up to 240 seconds. Omit
`wait_seconds` or pass zero to check immediately. Rejection or removal ends the wait. If time runs
out, the response gives the current state. Only released output is returned. Pass `page` for more.
A block that ran gives `columns`, the width of the terminal it ran in, so a line that long may have been cut to fit,
and `owner_typed_into_the_terminal` when you typed into it while it ran.
`rerun_block(agent, name, why)` asks for a fresh run and read decision.

## Queue

Queue holds the blocks agents propose, grouped by state, the groups that need you first:

- Asks to run: proposed blocks, and blocks an agent asks to run again
- Waits for read: blocks that ran and wait for Let agent read or Keep hidden
- Running: queued and running blocks
- Ran: blocks whose read is decided, a failed one marked failed, and rejected blocks

Each group shows its count and folds, and an empty group is not drawn. A row names its state only where its group
does not: asks to run again, failed, kept hidden or rejected. Open a row to see its script, actions and output at
`/b/<id>`. On wide screens the list stays beside it. Use the session chips to narrow the list.

Queue keeps the latest 100 blocks, newest first in each group. Names use up to 40 lowercase letters, digits,
hyphens or underscores. Rejecting a block frees its name. Run again moves a block to the top.
A session can approve runs and reads automatically. Otherwise use Run and then Let agent read,
or Run and let read to release the result as soon as the command ends. Run opens the session's terminal page
(see Terminal), and a running block's own page offers Open terminal and Interrupt.

## Find

Ctrl+K, or ⌘K on a Mac, opens a finder of named blocks and buttons on every page with the nav;
on the phone, tap Find. Typed letters match a name in order, and a name that starts with them
comes first. Enter or a tap opens the block's page, or the button's place on Buttons.

## Colours

Scripts are coloured by their session's type: bash as shell, iex as Elixir, psql and mysql as SQL.
Keywords, strings, numbers and comments each get a colour, and `{{name}}` variables keep their mark.
A block whose session is gone stays plain, and output is never coloured. A proposed
script shows coloured; Edit swaps in a text field, and Run sends whatever the field holds.

## Folds

Script and output fold separately. A finished section longer than ten lines starts folded.

## Test

```
nix develop -c cargo test
```

`tests/e2e.rs` drives a headless chromium from the dev shell against the binary, started with the
unit's narrow environment.

The merge gate is in [CONTRIBUTING.md](CONTRIBUTING.md).

## Icons

`src/icons/*.svg` are the sources of the PNGs in `src/static/`; after changing one, render it again with
`nix run nixpkgs#imagemagick -- -background none src/icons/icon.svg -resize 512x512 src/static/icon-512.png` (likewise for 192 and
for `icon-maskable.svg` to `icon-maskable-512.png`).

## Data

`$AI_DEV_HOME/one-off.json` (mode 0600) holds the kept blocks with their masked output, written on
every change to one. After a restart a block that was queued or running loads as failed, with the output
`ai-dev stopped while it ran`.

Variable values, including secrets,
are in `variables.json` (mode 0600). Secret values are filled in when a block runs and masked in output;
agents see only their names. Masking matches only the literal value, so a block that transforms a secret
(`echo {{pw}} | base64`) prints something it cannot mask: keep the read policy at `ask` for sessions
that use secrets. The raw terminal log in `runtime/` (mode 0600) keeps the commands a block typed, secret values
included, until the session stops.

## Typing into a running block

A block that asks for something, such as a `sudo` password, an ssh passphrase or a `psql` prompt, gets its
answer from you in the session's terminal page, where Run takes you. What you type goes to the program as in
`tmux attach`; ai-dev stores no copy of it, and a prompt that does not echo leaves it out of the output and the log.
A block you typed into is marked: the agent reads it only after you choose Let agent read, even after Run and let
read or under an auto read policy, and `read_block` says you typed into the terminal, never what. Typing from
`tmux attach` is not seen. `sudo`'s own credential cache is left alone, so later blocks in that session within its
timeout run `sudo` without asking. A prompt not answered within the session's block seconds fails the block, and
`Run again` retries it.

gpg asks for its passphrase in a bar on the terminal page once it is set up as in [Passphrases](#passphrases).
What a full-screen program draws, such as a pager or gpg's own passphrase dialog without that bar, is not kept in
a block's output: one line, `‹full-screen program, screen not kept›`, stands where it was.

Block text reaches tmux through stdin (`load-buffer`, `paste-buffer -d`), never as arguments, so `ps` does not
show it. A bash session gets a block as one command, so the shell has read every line before the first one runs
and a prompt gets only what you type. The output starts after the echo of that command. Lines after one that
opens another program's prompt, such as `ssh host`, run when that program ends, and the block runs until then.
Setup commands and iex, psql and mysql sessions are typed line by line; there the end marker is typed again after
each Enter you type, so a block whose prompt took the marker still ends.

`Interrupt` also stops the rest of a bash block. Nothing after the interrupted program runs, whether Ctrl-C killed
it or it caught Ctrl-C and left on its own, as ping does. A program that stays up after Ctrl-C, such as psql or
less, keeps the block running, and the rest is dropped once it ends. This works for a shell that runs as you on
this machine. In a shell opened over ssh or as another user, the rest still runs when the program catches Ctrl-C.
After an interrupt the end marker is typed again in every session.

## Terminal

A running session's `Terminal ↗` link, in Queue and on the Sessions page, opens `/sessions/<name>/terminal`
in a new tab: a live xterm.js view of the session. Typing works as in `tmux attach`. While a block or a button runs,
the line under the name says so, such as `Block sign-release is running here: what you type goes into its output.`,
and its Interrupt sends Ctrl-C, also while you are scrolled up.

The wheel or two fingers scroll through the last 2000 lines of the session, and the top right corner shows the
place, such as `[5/177]`. Scrolling down, typing on a page, a key of the key row and a change of the terminal's size
go back to the newest line, so what you type arrives whole. The place belongs to the session: every page and
`tmux attach` on it scroll together, and closing the last page goes back to the newest line. In `tmux attach` itself
`q` goes back, as in any tmux, and so it does for a view opened with tmux's own keys. A full-screen program such as
`less` gets arrow keys instead, one per line, and a program that reads the mouse itself, such as `htop`, gets the wheel. A
scroll does not count as typing into a running block.

One finger selects: drag it, or hold it on a word for half a second, where a path or an address is one word. So does a
mouse drag. A Copy button above the selection puts the text on the clipboard and clears the selection; if the browser
refuses, the button shows why and the text stays selected. On a touch screen two handles move the ends of the selection.
A tap only clears the selection, and the next tap opens the keyboard. Cmd+C copies and clears it; typing, a key of the
key row, a scroll, Interrupt and opening View clear it. New output and a new size of the page wait while text is selected and show once it is cleared; past 1 MB of
waiting output the selection clears by itself. A selection holds at most what is on the screen, and two windows side by
side are copied together, row by row. In a program that reads the mouse a tap is a click and two fingers are the wheel,
while one finger still selects; a mouse drag goes to the program.

View opens a bar over the terminal; a tap on the terminal or on View closes it, and in full screen a tap on ⋯. The device keeps the text size and
the key row's setting for all its sessions.

- A− and A+ change the text size, from 8 to 24. It starts at 13.
- Keys sets the key row to auto, on or off. On auto the row comes and goes with the on-screen keyboard, which the page
  knows from its own height. It cannot see a floating or split keyboard, so set Keys to on for one, and a split screen
  can look like a keyboard, so set Keys to off there. On a device with no touch screen the row stays away until you
  set Keys to on.
- Full screen hides the name row and the bars of the browser and Android. A small ⋯ at the right edge opens the same
  bar, where Full screen is blue: tap it to leave. When Android, or a swipe down on an iPad, brings the bars back, the
  name row stays hidden and the button is no longer blue: one tap hides the bars again. On an iPhone it hides the name
  row only. A reload, a stopped session and a dropped connection end full screen. Esc on a physical keyboard goes to the terminal in Chrome on
  computers and from Android 16 QPR2 on; on an older Android the first Esc brings the bars back.

Run on a block or a button in a running session opens this page in the same tab. The block starts once the page has
sized the session to your screen, or after 5 seconds without one, so a dialog it opens draws to fit; a block a
session runs on its own starts at once. When it ends, a popup over the terminal shows its output. An agent's block
offers Let agent read and Keep hidden; your own block offers Back to the block, a button Back to <name>. Each
takes you back to the page you tapped Run on, and Stay in the terminal closes the popup. While a page terminal is open the session fits the page;
after the last one closes it goes back to 220×50, also when ai-dev starts again. A program that redraws on resize
(`top`, `less`, a readline prompt) puts that redraw into a running block's output when a page terminal opens or
closes, when you change the text size, when the key row comes or goes, when you enter or leave full screen, and on
Android when the keyboard opens or closes: the terminal page asks the browser to shrink it above the keyboard, and the
key row that comes with the keyboard stays in reach there; iOS ignores that and covers it. An open page terminal is an
attached client, so the session does not idle out meanwhile. Secrets show unmasked there, as in `tmux attach`; no
agent reads this channel. The page talks to a tmux client the server runs under a PTY, over a WebSocket that needs
the passkey login and refuses a page from any origin but `AI_DEV_ORIGIN`.

## Clipboard

In a session, `ai-dev copy` puts its stdin on the clipboard of the device showing the session's
terminal page, and `ai-dev paste` prints that clipboard. With several pages open, the one typed in
last is used. A paste shows a bar on the page, and nothing is read until you choose **Allow once**;
every paste asks again. When the browser refuses a copy without a tap, a bar asks you to tap **Copy**,
and a newer copy takes the place of one still waiting. Keys keep going to the terminal while a bar is
up. Both commands fail with a reason when no terminal page is open, when you deny or dismiss, when
nobody answers within 30 seconds, or when the browser refuses. They reach ai-dev over a socket only
you can open, so no agent calls them, but a block you approve can run them. Each session has its name in `AI_DEV_SESSION`.

## Questions

A script in a session asks you through a bar on the session's terminal page:

```sh
ai-dev confirm "Deploy 1.4.0 to production?" && ./deploy
ai-dev confirm --passkey "Drop the staging database?"
target=$(ai-dev choose "Deploy where?" test staging production)
```

The bar's first line, *A program in this session asks:*, is ai-dev's own; the script's text sits in
bold under it, so a block an agent wrote cannot pass its text off as ai-dev's. `confirm` offers
**No** and **Yes**, `choose` a button per choice and **Dismiss**, and prints the choice tapped. The
text is one line of up to 200 characters, and `choose` takes two to eight choices of up to 40
characters each; a call outside that fails before any bar shows. Keys keep going to the terminal
while the bar is up.

With no terminal page open the command waits, with no time limit of its own, and the bar shows on
the next terminal page of the session; a running block's page says a question waits. A block still
ends at its block seconds. Ctrl-C on the command takes the bar away. One question waits per session,
and a second fails at once.

The command ends with 0 for **Yes** or a choice, 1 for **No** or **Dismiss**, and 2 when it could not
ask: ai-dev is not running, the call is outside a session, another question waits, or the passkey
check failed. The reason goes to stderr.

With `--passkey` the bar offers **Confirm with passkey** instead of **Yes**, and only a passed
passkey check, the same one as signing in, answers yes; a refused or failed check ends the command
with 2. It is a speed bump against a mistaken tap, a session that runs on its own or an unlocked
phone. It is no lock: a script can leave the flag out, and a session runs as the same user as ai-dev.

## Passphrases

When gpg asks for a passphrase in a session whose terminal page is open, the question shows in a bar on that page.
The bar's first line, *A program in this session asks for a passphrase:*, is ai-dev's own, and gpg's text sits in bold
under it, with the error after a wrong passphrase in red. The field takes the keyboard; Enter or **OK** sends the
passphrase, Esc or **Cancel** ends the prompt. gpg's yes-or-no questions show in the bar of `ai-dev confirm`, with
gpg's own button labels.

gpg asks through a program its agent names. The module installs `ai-dev-pinentry`, and the account that runs ai-dev
names it in `~/.gnupg/gpg-agent.conf`:

```
pinentry-program /run/current-system/sw/bin/ai-dev-pinentry
```

gpg-agent takes the line after `gpgconf --reload gpg-agent`, which also drops the passphrases it had cached. A session
that ran before ai-dev was updated asks in the bar after its next start. To go back, remove the line and reload again;
remove it too before rolling the system back to one without `ai-dev-pinentry`, or gpg cannot ask at all.

gpg's own dialog, the `stockPinentry` of the module, still asks when no terminal page of the session is open, when
ai-dev does not answer within two seconds, for Emacs, and for every call from outside a session. A session tells gpg
its name in `PINENTRY_USER_DATA`; `PINENTRY_USER_DATA= gpg …` gets gpg's own dialog in a session too. Both hold
while systemd starts gpg-agent, as NixOS does: an agent that a gpg inside a session started keeps that session's name
and sends it for calls that have none. The bar shows only for an ai-dev at its default data folder, since gpg-agent
does not pass `AI_DEV_HOME` on.

A page that closes while its bar is up leaves the prompt waiting for the session's next terminal page, with no time
limit: `pinentry-timeout` is not followed, and gpg-agent holds the account's other prompts meanwhile. Ctrl-C on gpg takes the bar away. One
question waits per session, and a passphrase asked for while another waits fails in gpg as a general error.
While the field has the keyboard, the page's key row types its characters into the field and its Esc cancels. The popup
of a block that ends meanwhile waits until the bar is gone. A bar that goes while you type leaves the keyboard on
nothing until your next tap, so the rest of a half-typed passphrase does not reach the shell.

The passphrase goes from the page through the proxy in front of ai-dev, as a WebSocket message, to ai-dev and on to
gpg-agent. ai-dev holds it in ordinary memory for that moment and writes it to no file, log, block output or other
page. A block answered through the bar counts as typed into, so its output waits for Let agent read. The bar says
*a program* because ai-dev does not check that gpg is the one asking: any program you run in a session can ask this
way, as it can draw a dialog of its own.

## Buttons

A button is a text file in its session's folder, `$AI_DEV_HOME/sessions/<session>/`, or in a group folder
inside it. Both layouts can sit side by side:

```
sessions/sh/
  type, start, setup, block_seconds
                         the session itself, never buttons
  hello.sh               a button without a group
  greetings/
    hello.sh             a button in the group greetings
```

where `hello.sh` could contain

```sh
# Says hello
echo hello
```

Every other visible file is a button, with or without an extension; `start.sh` is the button `start`. Hidden
files are left out. Buttons shows a heading per session, its buttons without a group first, then a subheading
per group, all in name order. Groups are one level deep: a folder inside a group is listed with its reason and
no Run.
Buttons lists each button's name and Run. The name opens the button's page with its description, script and last output, in a box of ten lines that scrolls.
Run starts the script in a running session and opens its terminal page, where you answer its prompts. If the session is stopped, choose
**Start and run** to start it and wait for setup, or **Cancel** to keep the previous output.
Run reads the file again after setup and fills in the session's profile variables.
The file needs no executable bit. Edit the file to change
the script. The name before the first dot must be a unique block name in its folder; a file that breaks
this, or cannot be read, is listed with its reason and no Run. The same name in two folders is two buttons,
each with its own last run.
When it ends, a popup there shows its output and Back to <name>. While it runs, the button's page offers Open
terminal and Interrupt, and its last-run box fills when the run ends.

Only you can see and run buttons. Their last runs and output live in `buttons.json` (0600)
and take no space in the list of 100 blocks.
