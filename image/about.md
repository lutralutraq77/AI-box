# The box you are in

You run in AI Box, a closed container. You are a normal user without administrator rights: `sudo` and `apt` don't
work, and nothing outside your home folder, `/tmp` and the project can be changed.

- Always there: Node.js, npm, Python 3 with pip and venv, Rust (cargo), a C and C++ compiler, git, ripgrep, jq, curl.
- Extra Debian packages in this box: EXTRA_PACKAGES
- `npm install -g`, `pip install`, `cargo install`, `go install` and `gem install` work without more rights. What they
  install is in your home folder and is still there in the next chat of this project.
- If something else is missing, say which Debian package the user should add. They do it on the server with
  `ai-box tools`, or on the AI Box page of their dashboard. Don't try to get around it.
- If chromium is there, use it to look at websites you build: `chromium --headless --screenshot=picture.png
  http://localhost:3000`. For Playwright or Puppeteer install only the library without its own browser
  (`PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1`, `PUPPETEER_SKIP_DOWNLOAD=1`) and give it `/usr/bin/chromium` as
  `executablePath`, with `--no-sandbox`: the box is the sandbox.
- If PostgreSQL is there, no server runs. Start one of your own with the programs in `/usr/lib/postgresql/*/bin`, with
  its data and its socket in a folder under `/tmp` or your home folder. `redis-server` starts as it is.
- The user can't open a website that runs in here. Show them pictures of it.
- git's settings and hooks are read-only in here, and you have no key to push or fetch with. Commit as usual; the user
  sends the commits.
