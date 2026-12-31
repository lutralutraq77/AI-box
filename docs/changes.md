# Decisions

- **No network at all in the box, and a guard outside it** (instead of a firewall inside). A firewall needs administrator powers in the box. A box without a network can't leak by a forgotten rule, and it works the same with Podman and Docker. The two are connected by a socket file.
- **A one-year token instead of a normal sign-in.** It works for all projects while each keeps its own chat history. It can't start Remote Control or reach claude.ai connectors.
- **git's settings and hooks are locked, and `.git` is mounted on itself.** Otherwise Claude could write a hook that runs with your rights when you use git outside the box. Mounting the folder stops it from being moved away and replaced.
- **SELinux labels are off for the box** (`label=disable`). With them on, Fedora would block the project folder, or its labels would have to be changed. Not yet tried on Fedora.
- **Docker without administrator rights isn't supported.** It would make Claude the administrator inside the box. Podman does this well.
- **Rewritten in Rust** (2026-12-29, the user's wish; it was Bash and Python before). It does the same: the old tests passed on it unchanged before they were rewritten too.
- **Only Rust's standard library.** A tool that guards your files shouldn't bring other people's code along. The price is a few small parts of our own, such as SHA-256, tested with the official examples.
- **The installer builds it in a container without a network.** So nobody needs Rust on the server, and nobody has to trust a ready-made program.
- **One finished program without outside parts** (musl, built in), so the same file works on every server and in the box.
- **A menu, drawn for e-ink** (2026-12-29, the user's choice). White on black, with black on white as a setting, no animation, big tiles that fill the terminal, one key press or click per action, whole pages instead of scrolling, and a number that always means the same thing. The commands stay for scripts.
- **Renamed from claude-box to AI Box** (2026-12-29, the user's wish). The command is `ai-box`. The repository keeps its old address until the user renames it on GitHub.
- **`ai-box program`, for a page that shows your boxes** (2026-12-29, for the dashboard's AI Box plugin). It answers in JSON and adds what a page needs: a list of sites that also closes the package sites, a site for one session only, every site at once, and signing in without a terminal. The token never goes to the page. Your home network stays closed whatever is on the list. The other commands work as before.
- **Two sessions at the same time.** After the rename to AI Box, starting a second session ended the first, because ai-box no longer recognised its own running process. It now looks at the program's exact name.
- **Extra tools are part of the image, and only a person picks them** (2026-12-31). Letting Claude use `apt` would need administrator powers in the box. So `ai-box tools` builds the box again with Debian packages, and nothing about the walls changes. The names are checked before they reach the build, and a list only counts after the build worked.
- **Claude is told what is in its box** (2026-12-31), in a file that it reads at every start and can't change. Without it, it tries `sudo apt install` first.
- **Programs that Claude installed come last in the search order** (2026-12-31), so nothing in its home folder can take the place of git or of ai-box's own check.
- **Chats are kept for ten years** (2026-12-31) instead of Claude Code's 30 days, so an old chat can be gone on with. `ai-box forget` still deletes them.
