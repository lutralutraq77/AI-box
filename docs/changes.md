# Decisions

- **No network at all in the box, and a guard outside it** (instead of a firewall inside). A firewall needs administrator powers in the box. A box without a network can't leak by a forgotten rule, and it works the same with Podman and Docker. The two are connected by a socket file.
- **A one-year token instead of a normal sign-in.** It works for all projects while each keeps its own chat history. It can't start Remote Control or reach claude.ai connectors.
- **git's settings and hooks are locked, and `.git` is mounted on itself.** Otherwise Claude could write a hook that runs with your rights when you use git outside the box. Mounting the folder stops it from being moved away and replaced.
- **SELinux labels are off for the box** (`label=disable`). With them on, Fedora would block the project folder, or its labels would have to be changed. Not yet tried on Fedora.
- **Docker without administrator rights isn't supported.** It would make Claude the administrator inside the box. Podman does this well.
