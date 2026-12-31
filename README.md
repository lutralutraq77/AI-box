# AI Box

Run Claude Code on a Linux server without letting it near your personal files.

You go to a project's folder and type `ai-box`. Claude Code starts in a closed container that sees that folder and nothing else of yours, with its extra reporting switched off, almost all of the network blocked, and a limit on how much of the server it can use.

**What it can't do:** Claude Code always sends your prompts, and the files Claude reads, [to Anthropic](https://code.claude.com/docs/en/data-usage). No sandbox changes that. ai-box limits what there is to read. Whether your chats are used to train new models, and whether they are kept for 5 years or 30 days, is a switch only you can set: [your privacy settings](https://claude.ai/settings/data-privacy-controls).

## Install

You need a Linux server that starts with systemd, a normal user on it (not root) that may use `sudo` once, a Claude plan (Pro or higher), and git.

1. Install Podman, a program that runs containers without administrator rights. On Debian 12 or Ubuntu 24.04 and newer:

   ```
   sudo apt install podman git
   ```

   On Fedora: `sudo dnf install podman git`. Docker works too, if you have it already, but not when it was installed as a snap: that one can't open the folders it needs.

2. Install ai-box:

   ```
   git clone https://github.com/lutralutraq77/claude-box ai-box && bash ai-box/install.sh
   ```

3. Give all boxes together their part of the server. The number is the disk space in GB; `sudo` asks for your password:

   ```
   ai-box limits 50
   ```

4. Make a project and start:

   ```
   ai-box new my-project
   cd /srv/ai-box/$USER/projects/my-project
   ai-box
   ```

   For a project that you have already, type `ai-box move` in its folder. It is copied, and the old folder stays as it is.

The first start downloads and builds the box, which takes a few minutes and about 2 GB. Then it asks you to sign in: open the link it shows on any computer, paste the code back, and paste the long token that appears. That is needed once a year.

If the server doesn't know the command, sign out of the server and in again.

The installer builds ai-box from the code you cloned, in a container without a network. You don't need Rust on the server.

## Commands

| Type | To |
| --- | --- |
| `ai-box` | start Claude in this folder |
| `ai-box -p "question"` | ask one question; anything that starts with `-` goes to Claude Code itself |
| `ai-box shell` | look around in the box yourself |
| `ai-box allow github.com` | let this project reach a site (`allow` alone shows the list, `block` takes one off) |
| `ai-box log` | see which sites the last session asked for |
| `ai-box login` | sign in again |
| `ai-box new my-project` | make an empty project |
| `ai-box move` | copy the project in this folder into the space of AI Box |
| `ai-box limits` | see how much space is left, and what each project takes |
| `ai-box limits 80 12` | give all boxes together 80 GB of disk space and 12 GB of memory |
| `ai-box update` | get the newest Claude Code |
| `ai-box tools browser go` | build the box with extra tools (`tools` alone shows what there is, `tools none` takes them out) |
| `ai-box forget` | delete Claude's chat history for this project |
| `ai-box forget gone` | delete it for projects whose folder is gone |
| `ai-box uninstall` | remove ai-box and everything it stored. Your projects go to `~/ai-box-projects` |

Other programs, such as the AI Box plugin of a dashboard, ask it things with `ai-box program`, which lists what there is. A project whose sites were chosen there gets only those: npm, PyPI and crates.io are closed until they are switched on.

To get a newer ai-box itself: `git pull` in the folder you cloned, then `bash install.sh`.

**Coming from an ai-box without limits?** Your sign-in stays. Type `ai-box limits 50` once, then `ai-box move` in the folder of each project. Its chats and its list of sites come along. When the new one works, type `ai-box forget` in the old folder to delete the old chats, and delete the folder yourself.

## What it does

- **Limits.** All boxes together can't use more of the server than you gave them. The disk space is reserved for them, so when it is full, only AI Box runs out. It can grow later, but not shrink. The memory is half of the server's, unless you choose. Swapping is off for them, one processor core always stays free, and the rest of the server goes first when both are busy. Everything a box can write, with its temporary files, is in that space.
- **Files.** Only the project's folder is in the box, and it has to be in the space of AI Box. It refuses to start in your home folder, hidden folders, system folders and other places that hold more than one project.
- **Secrets in the project.** These look empty to Claude: `.env*` and `*.env` files, SSH keys, `.netrc`, `.git-credentials`, `*.p12`, `*.pfx`, `*.kdbx`, and `*.pem`, `*.key` and `.npmrc` files that hold a private key or password. Files that are closed to reading are hidden too. Files ending in `.example`, `.sample` or `.template` stay readable.
- **Network.** The box has no network connection. Its only way out is a guard outside it, which passes on encrypted connections to Claude's own addresses, npm, PyPI and crates.io. Your home network is always blocked, even through an allowed name.
- **Reporting.** Usage statistics, error reports, surveys and `/feedback` are off, in settings that neither Claude nor a project can change.
- **Rights.** Claude runs as a normal user without any administrator powers, and can't reach Podman or Docker.
- **History.** Each project has its own chat history, so Claude can't read one project's chats from another. It is kept until you delete it with `ai-box forget`.
- **Safe by default.** Before Claude starts, the box checks that the network is closed, the secrets are hidden and the limits work. If not, it doesn't start.

## Tools in the box

Always there: Node.js, Python, Rust, a C and C++ compiler, git, ripgrep, jq and curl. What Claude installs with `npm install -g`, `pip install`, `cargo install`, `go install` or `gem install` goes to its own home folder, and is still there in the next session of that project.

Claude can't use `apt`, because that needs administrator powers. You can add more yourself, for all your projects:

```
ai-box tools browser go imagemagick
```

There are groups for a browser, C and C++, databases, documents, Go, Java, media, PHP, Ruby and Rust, and any other word is taken as the name of a [Debian package](https://packages.debian.org). The list replaces the one before, so name all that you want. The box is built again, which takes a few minutes. If that fails, the box stays as it was. Sessions that run keep the old box. The tools are for all your projects, and take room outside the limited space.

The package sites of npm, Python and Rust are open from the start. For the others, allow what the project needs: `proxy.golang.org` and `sum.golang.org` for Go, `rubygems.org` and `index.rubygems.org` for Ruby, `repo.packagist.org` for PHP, `repo.maven.apache.org` for Java.

## Good to know

- **What the limits don't cover.** The box program itself, about 2 GB, is outside the space, and only you can change it. The speed of the disk and of the internet connection is shared with the server. A box that uses all the memory can end the work of your other boxes, but nothing else.
- **Claude can change and delete everything in the project's folder**, including its git history. Keep a copy elsewhere, such as on GitHub.
- **Look at Claude's changes before you run them outside the box.** A build file or script that Claude wrote runs with your own rights there. git's own hooks and settings are locked, and you get a warning if new ones appear or something changed. The warning comes after the session, so read it before you use git there.
- **Don't edit a secret file while Claude is running in that project.** Saving it takes the cover off, so ai-box stops the session within about a second. `ai-box --continue` picks it up again.
- **No passwords in git addresses.** If git's settings in the project hold a password or token, ai-box doesn't start and says which file it is.
- **Push from outside the box.** Your keys aren't in it. Commits made inside carry the name "ai-box".
- **Secrets it can't recognise stay readable**: a password in a normal file, an old `.env` in the git history, or a secret file you add while Claude is running.
- **A site you allow can also receive things.** The package sites are allowed from the start, and someone with an account there could be sent data. Allow only what the project needs.
- **Websites you build** can be tried by Claude inside the box, and with `ai-box tools browser` it can take pictures of them. You can't open them from outside. Start them outside the box for that.
- Claude's web search works, because Anthropic does the searching. Opening a page works only for allowed sites.
- Remote Control and claude.ai connectors don't work in the box.
- A container shares the server's Linux kernel. Against an unknown hole in Linux itself, only a separate virtual machine helps.

## Working on it

ai-box is written in Rust, with nothing but Rust's own standard library, so there is no other code to trust. One program does everything: on the server it is the command, in a container of its own it is the network guard, and inside the box it checks that the box is closed.

`bash scripts/check.sh` runs every check. It needs Rust and shellcheck. The tests start real containers, but under their own name, so they leave your own boxes alone. [docs/brief.md](docs/brief.md) says what the tool has to do.
