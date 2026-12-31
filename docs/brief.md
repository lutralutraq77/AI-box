# Brief: a private box for Claude Code

Status: approved on 2026-12-29.

**What it is.** One command for a Linux server without a screen. Run it in a project folder over SSH, and Claude Code starts in a closed container that sees that folder and nothing else of yours.

**Who it is for.** One person, on their own servers, signed in with your own Claude plan. The tool stores no payment details, health data or other people's details. That makes this a **Small** project in your workflow: this brief, the build, then a final check on your server. If any of that is wrong, the size changes.

## What goes in, what comes out

- In: a project folder, and what you type to Claude.
- Out: Claude's changes in that folder. Its sign-in and chat history stay in a separate storage place that belongs to the box.

## What it can't do

Claude Code always sends your prompts, and the files Claude reads, to Anthropic. That is how it works, and no sandbox changes it. The box limits what there is to read, and turns off the extra reporting.

Whether your chats train new models, and whether they are kept for 5 years or 30 days, is a switch in your account that only you can set: https://claude.ai/settings/data-privacy-controls

## Must-haves, and the check for each

1. **Easy.** One install command, then `ai-box` in a project folder. Check: from a clean server to a first answer by following only the README.
2. **Only the project folder is visible.** Check: a marker file in your home folder, `~/.ssh` and another project can't be found or read from inside, by Claude's own file tools or by shell commands.
3. **It refuses unsafe folders.** Check: starting it in your home folder, `/`, `/etc` or a folder that contains your home stops with a clear message.
4. **Secrets in the project are hidden.** Check: `.env` files and private keys in the folder look empty from inside, and are unchanged outside.
5. **Extra reporting is off.** Usage statistics, error reports, surveys and `/feedback` are switched off, and a project can't switch them back on. Check: the network log of a session shows no contact with the reporting services.
6. **Closed network.** Only Claude's own addresses and the common package sites (npm, PyPI, crates.io) work. Your home network and everything else are blocked. One command, run outside the box, allows another site for one project. Check: a blocked site, a direct IP address and a home network address all fail.
7. **No way up.** Claude doesn't run as the server's administrator and can't reach the container program. Check: attempts to do either fail.
8. **Fails closed.** If the network block or a hidden file can't be set up, Claude doesn't start. Check: break each one on purpose.
9. **Easy to clean up.** One command each to update, to delete the chat history and to remove everything. Check: nothing is left after removal, and your project is untouched.

10. **It can't use up the server** (added on 2026-12-31, on the user's wish: "I want it to be fully sandboxed"). All boxes together get one part of the disk, and one limit on memory, processes and processor time. Check: filling every folder that a box can write in, and all of its memory, ends inside the limit. Without the limits, Claude doesn't start.
11. **Full projects work in it** (added on 2026-12-31, on the user's wish to work on proper projects). A person can add a browser, other languages, databases or any Debian package to the box. What Claude installs itself is still there in the next session. Check: Claude's browser takes a picture of a website that runs in the box, an unknown package leaves the box as it was, and none of it needs administrator rights inside.

## What you give up

- Projects have to be in the space of AI Box, not anywhere in your home folder.

- Pushing to GitHub happens outside the box, because your keys aren't in it.
- Claude's Remote Control may not work, because switching off the reporting also switches off something it needs.

## Left out

Mac and Windows, a web page or app, other AI tools, several users, and protection against an unknown hole in Linux itself (that needs a full virtual machine).

## How

A container run by Podman without administrator rights, or Docker where Podman isn't there. Claude Code's built-in sandbox isn't enough: it covers shell commands but not Claude's own file reading, and its documentation says it isn't a security boundary.

The closest existing tool found is [ccbox](https://github.com/guimou/ccbox) (Apache 2.0, made for Fedora). It shows only the current folder, and has an optional network block. Its page doesn't mention must-haves 3, 4, 5 or 8. It was read, not tried.

## Budget and when to stop

- Budget: one version, and at most about an hour of your own time for reading, trying and the final check.
- Stop if must-have 2 or 6 can't be shown to hold on your server, or if ccbox turns out to do all of this already.

## Sources

- https://code.claude.com/docs/en/data-usage
- https://code.claude.com/docs/en/sandbox-environments
- https://code.claude.com/docs/en/sandboxing
