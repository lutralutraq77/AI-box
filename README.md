# claude-box

Run Claude Code on a Linux server without letting it near your personal files.

You go to a project's folder and type `claude-box`. Claude Code starts in a closed container that sees that folder and nothing else of yours, with its extra reporting switched off and almost all of the network blocked.

**What it can't do:** Claude Code always sends your prompts, and the files Claude reads, [to Anthropic](https://code.claude.com/docs/en/data-usage). No sandbox changes that. claude-box limits what there is to read. Whether your chats are used to train new models, and whether they are kept for 5 years or 30 days, is a switch only you can set: [your privacy settings](https://claude.ai/settings/data-privacy-controls).

## Install

You need a Linux server, a normal user on it (not root), a Claude plan (Pro or higher), and git.

1. Install Podman, a program that runs containers without administrator rights. On Debian 12 or Ubuntu 24.04 and newer:

   ```
   sudo apt install podman git
   ```

   On Fedora: `sudo dnf install podman git`. Docker works too, if you have it already.

2. Install claude-box:

   ```
   git clone https://github.com/lutralutraq77/claude-box && bash claude-box/install.sh
   ```

3. Go to a project and start:

   ```
   cd my-project
   claude-box
   ```

The first start downloads and builds the box, which takes a few minutes and about 2 GB. Then it asks you to sign in: open the link it shows on any computer, paste the code back, and paste the long token that appears. That is needed once a year.

If the server doesn't know the command, sign out of the server and in again.

The installer builds claude-box from the code you cloned, in a container without a network. You don't need Rust on the server.

## Commands

| Type | To |
| --- | --- |
| `claude-box` | start Claude in this folder |
| `claude-box -p "question"` | ask one question; anything that starts with `-` goes to Claude Code itself |
| `claude-box shell` | look around in the box yourself |
| `claude-box allow github.com` | let this project reach a site (`allow` alone shows the list, `block` takes one off) |
| `claude-box log` | see which sites the last session asked for |
| `claude-box login` | sign in again |
| `claude-box update` | get the newest Claude Code |
| `claude-box forget` | delete Claude's chat history for this project |
| `claude-box uninstall` | remove claude-box and everything it stored |

To get a newer claude-box itself: `git pull` in the folder you cloned, then `bash install.sh`.

## What it does

- **Files.** Only the project's folder is in the box. It refuses to start in your home folder, hidden folders, system folders and other places that hold more than one project.
- **Secrets in the project.** These look empty to Claude: `.env*` and `*.env` files, SSH keys, `.netrc`, `.git-credentials`, `*.p12`, `*.pfx`, `*.kdbx`, and `*.pem`, `*.key` and `.npmrc` files that hold a private key or password. Files that are closed to reading are hidden too. Files ending in `.example`, `.sample` or `.template` stay readable.
- **Network.** The box has no network connection. Its only way out is a guard outside it, which passes on encrypted connections to Claude's own addresses, npm, PyPI and crates.io. Your home network is always blocked, even through an allowed name.
- **Reporting.** Usage statistics, error reports, surveys and `/feedback` are off, in settings that neither Claude nor a project can change.
- **Rights.** Claude runs as a normal user without any administrator powers, and can't reach Podman or Docker.
- **History.** Each project has its own chat history, so Claude can't read one project's chats from another.
- **Safe by default.** Before Claude starts, the box checks that the network is closed and the secrets are hidden. If not, it doesn't start.

## Good to know

- **Claude can change and delete everything in the project's folder**, including its git history. Keep a copy elsewhere, such as on GitHub.
- **Look at Claude's changes before you run them outside the box.** A build file or script that Claude wrote runs with your own rights there. git's own hooks and settings are locked, and you get a warning if new ones appear or something changed. The warning comes after the session, so read it before you use git there.
- **Don't edit a secret file while Claude is running in that project.** Saving it takes the cover off, so claude-box stops the session within about a second. `claude-box --continue` picks it up again.
- **No passwords in git addresses.** If git's settings in the project hold a password or token, claude-box doesn't start and says which file it is.
- **Push from outside the box.** Your keys aren't in it. Commits made inside carry the name "claude-box".
- **Secrets it can't recognise stay readable**: a password in a normal file, an old `.env` in the git history, or a secret file you add while Claude is running.
- **A site you allow can also receive things.** The package sites are allowed from the start, and someone with an account there could be sent data. Allow only what the project needs.
- **Websites you build** can be tried by Claude inside the box, but you can't open them from outside. Start them outside the box for that.
- Claude's web search works, because Anthropic does the searching. Opening a page works only for allowed sites.
- Remote Control and claude.ai connectors don't work in the box.
- A container shares the server's Linux kernel. Against an unknown hole in Linux itself, only a separate virtual machine helps.

## Working on it

claude-box is written in Rust, with nothing but Rust's own standard library, so there is no other code to trust. One program does everything: on the server it is the command, in a container of its own it is the network guard, and inside the box it checks that the box is closed.

`bash scripts/check.sh` runs every check. It needs Rust and shellcheck. The tests start real containers, but under their own name, so they leave your own boxes alone. [docs/brief.md](docs/brief.md) says what the tool has to do.
