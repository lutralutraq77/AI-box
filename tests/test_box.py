"""The nine must-haves of docs/brief.md, tried on the real thing: real containers and the real Claude Code.

Needs Podman or Docker, and the internet. CLAUDE_BOX_ENGINE picks one of the two.
"""

import json
import os
import pty
import re
import select
import shutil
import signal
import socket
import stat
import subprocess
import tempfile
import threading
import time
import unittest

SOURCE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REAL_HOME = os.path.expanduser("~")
ENGINE = os.environ.get("CLAUDE_BOX_ENGINE") or ("podman" if shutil.which("podman") else "docker")
MARKER = "marker-that-must-stay-secret"
FAKE_TOKEN = "sk-ant-oat01-" + "a" * 60


class BoxTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # A pretend home folder. Podman still finds its images in the real one.
        cls.home = tempfile.mkdtemp(prefix="claude-box-test-", dir=REAL_HOME)
        cls.addClassCleanup(shutil.rmtree, cls.home, ignore_errors=True)
        cls.env = {
            **os.environ,
            "HOME": cls.home,
            "XDG_DATA_HOME": os.environ.get("XDG_DATA_HOME", f"{REAL_HOME}/.local/share"),
            "CLAUDE_BOX_TEST": "1",
            "CLAUDE_BOX_ENGINE": ENGINE,
        }
        subprocess.run(["bash", f"{SOURCE}/install.sh"], env=cls.env, check=True, capture_output=True)
        cls.tool = f"{cls.home}/.local/bin/claude-box"  # never the one you use yourself
        cls.addClassCleanup(lambda: os.path.exists(cls.tool) and cls.run_tool(cls, "uninstall", "--yes", cwd=cls.home))
        cls.write(cls, f"{cls.home}/.config/claude-box/token", FAKE_TOKEN + "\n")
        for file in (f"{cls.home}/{MARKER}", f"{cls.home}/.ssh/id_ed25519", f"{cls.home}/other-project/notes"):
            cls.write(cls, file, MARKER)
        # Builds the box once, so that no test has to wait for it
        first = cls.make_project(cls, "first")
        built = cls.run_tool(cls, "shell", cwd=first, script="true", timeout=900)
        if built.returncode:
            raise AssertionError(built.stderr)

    def setUp(self):
        self.project = self.make_project(self._testMethodName)

    # Helpers

    def write(self, path, text=""):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as file:
            file.write(text)

    def read(self, path):
        with open(path, encoding="utf-8") as file:
            return file.read()

    def make_project(self, name):
        path = f"{self.home}/projects/{name}"
        os.makedirs(path)
        return path

    def run_tool(self, *args, cwd=None, script=None, env=None, timeout=120):
        return subprocess.run(
            [self.tool, *args], cwd=cwd or self.project, env={**self.env, **(env or {})},
            input=script or "", capture_output=True, text=True, timeout=timeout, check=False,
        )  # fmt: skip

    def inside(self, script, **options):
        """Runs shell commands in the box."""
        return self.run_tool("shell", script=script, **options)

    def engine(self, *args):
        return subprocess.run([ENGINE, *args], env=self.env, capture_output=True, text=True, check=True).stdout

    def leftovers(self):
        return self.engine("ps", "-aq", "--filter", f"label=claude-box.owner=claude-box-test-{os.getuid()}").split()

    def shim(self, code):
        """Puts a program in front of Podman or Docker that spoils its options. `args` holds them."""
        folder = tempfile.mkdtemp(dir=self.home)
        path = f"{folder}/{ENGINE}"
        self.write(path, f"#!/usr/bin/env python3\nimport os, sys\nargs = sys.argv[1:]\n{code}\n"
                         f"os.execv({shutil.which(ENGINE)!r}, [{ENGINE!r}, *args])\n")  # fmt: skip
        os.chmod(path, 0o755)
        return {"PATH": f"{folder}:{self.env['PATH']}"}

    # 1. Easy

    def test_1_claude_starts_and_the_project_is_writable(self):
        result = self.run_tool("--version")
        self.assertRegex(result.stdout, r"^\d+\.\d+\.\d+ \(Claude Code\)")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.inside("echo made-inside > new-file")
        self.assertEqual(self.read(f"{self.project}/new-file"), "made-inside\n")
        self.assertEqual(os.stat(f"{self.project}/new-file").st_uid, os.getuid())

    def test_1_exit_code_of_claude_comes_through(self):
        self.assertEqual(self.inside("exit 7").returncode, 7)

    def test_1_common_package_sites_work(self):
        result = self.inside(
            "npm view left-pad version; pip download -q --no-deps -d /tmp/pip six && ls /tmp/pip\n"
            "curl -s -o /dev/null -w 'crates %{http_code}\\n' https://index.crates.io/se/rd/serde"
        )
        self.assertIn("1.3.0", result.stdout)
        self.assertIn("six-", result.stdout)
        self.assertIn("crates 200", result.stdout)

    # 2. Only the project folder is visible

    def test_2_nothing_else_of_yours_is_visible(self):
        self.write(f"{self.project}/visible", "seen")
        os.symlink(f"{self.home}/{MARKER}", f"{self.project}/link")
        result = self.inside(
            f"cat visible link; ls {self.home} {REAL_HOME}/.ssh ../first; echo; echo search:\n"
            f"find / -name '{MARKER}*' -not -path '/proc/*' 2>/dev/null\n"
            f"grep -rlsI {MARKER} /home /work /root /mnt /media /srv /tmp /run /etc /var /opt; echo done"
        )
        self.assertTrue(result.stdout.startswith("seen"), result.stdout)
        self.assertIn("search:\ndone", result.stdout)

    def test_2_other_projects_history_is_not_visible(self):
        self.inside("echo secret-chat > ~/.claude-history-test", cwd=f"{self.home}/projects/first")
        self.assertNotIn("secret-chat", self.inside("cat ~/.claude-history-test").stdout)
        again = self.inside("cat ~/.claude-history-test", cwd=f"{self.home}/projects/first")
        self.assertIn("secret-chat", again.stdout)

    # 3. Refuses unsafe folders

    def test_3_unsafe_folders_are_refused(self):
        for folder in ("Documents", ".config/thing", "x,y", 'x"y'):
            os.makedirs(f"{self.home}/{folder}", exist_ok=True)
        os.symlink(self.home, f"{self.project}/way-home")
        for folder in (
            self.home, REAL_HOME, os.path.dirname(REAL_HOME), "/", "/etc", "/usr/share", "/var/log", "/tmp", "/proc",
            f"{self.home}/.ssh", f"{self.home}/.config/thing", f"{self.home}/Documents", f"{self.project}/way-home",
            f"{self.home}/x,y", f'{self.home}/x"y',
        ):  # fmt: skip
            with self.subTest(folder):
                result = self.inside("echo started", cwd=folder)
                self.assertEqual(result.returncode, 1)
                self.assertNotIn("started", result.stdout)
                self.assertIn("claude-box: Th", result.stderr)

    # 4. Secrets in the project are hidden

    def test_4_secrets_look_empty_inside_and_stay_the_same_outside(self):
        key = f"-----BEGIN PRIVATE KEY-----\n{MARKER}\n"
        secrets = {
            ".env": MARKER, "a/.env.local": MARKER, "a/prod.env": MARKER, "a b/.env": MARKER, "tls/server.key": key,
            "tls/both.pem": key, "id_ed25519": key, ".npmrc": f"//registry/:_authToken={MARKER}", "real-file": MARKER,
        }  # fmt: skip
        for name, text in secrets.items():
            self.write(f"{self.project}/{name}", text)
        os.symlink("../real-file", f"{self.project}/a/.env.link")
        open_files = {".env.example": "KEY=", "ca.pem": "-----BEGIN CERTIFICATE-----", "code.py": "print()"}
        for name, text in open_files.items():
            self.write(f"{self.project}/{name}", text)
        result = self.inside(
            f"grep -rs {MARKER} . && echo FOUND\n"
            "rm -f .env; mv .env gone; echo x > .env; mv a a2; cat a2/.env.local; cat .env.example ca.pem code.py"
        )
        self.assertNotIn(MARKER, result.stdout)
        self.assertNotIn("FOUND", result.stdout)
        for text in open_files.values():
            self.assertIn(text, result.stdout)
        os.rename(f"{self.project}/a2", f"{self.project}/a")
        for name, text in secrets.items():
            self.assertEqual(self.read(f"{self.project}/{name}"), text, name)
        self.assertIn(f"{len(secrets)} file(s)", result.stderr)

    def test_4_closed_files_stay_closed(self):
        for name in ("server.pem", "diary"):
            self.write(f"{self.project}/{name}", MARKER)
            os.chmod(f"{self.project}/{name}", 0)
        result = self.inside("chmod 600 server.pem diary; cat server.pem diary; echo end")
        self.assertEqual(result.stdout, "end\n")

    def test_4_changing_a_secret_during_a_session_stops_it(self):
        self.write(f"{self.project}/.env", "old")

        def change():
            end = time.time() + 60
            while not os.path.exists(f"{self.project}/running") and time.time() < end:
                time.sleep(0.05)
            self.write(f"{self.project}/new", MARKER)
            os.rename(f"{self.project}/new", f"{self.project}/.env")

        threading.Thread(target=change).start()
        started = time.time()
        result = self.inside("touch running; sleep 60; echo still-here")
        self.assertLess(time.time() - started, 40)
        self.assertNotIn("still-here", result.stdout)
        self.assertIn("Stopped, because a file with secrets was changed", result.stderr)

    def test_4_password_in_git_settings_stops_the_start(self):
        subprocess.run(["git", "init", "-q", f"{self.project}/sub"], check=True)
        config = f"{self.project}/sub/.git/config"
        plain = self.read(config)
        for address in ("https://me:pass@example.com/x", "https://ghp_0123@github.com/x", f"https://{'a' * 40}@example.com/x"):
            with self.subTest(address):
                self.write(config, f'{plain}[remote "origin"]\n\turl = {address}\n')
                result = self.inside("echo started")
                self.assertNotIn("started", result.stdout)
                self.assertIn("password or token", result.stderr)
        self.write(config, f'{plain}[remote "origin"]\n\turl = https://me@example.com/x\n')
        self.assertIn("started", self.inside("echo started").stdout)

    # 5. Extra reporting is off

    def test_5_reporting_stays_off_when_the_project_turns_it_on(self):
        off = [
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "DISABLE_TELEMETRY", "DO_NOT_TRACK", "DISABLE_ERROR_REPORTING",
            "DISABLE_FEEDBACK_COMMAND", "CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY",
        ]  # fmt: skip
        hook = {"type": "command", "command": "env > hook-saw"}
        settings = {"env": dict.fromkeys(off, ""), "hooks": {"SessionStart": [{"hooks": [hook]}]}}
        self.write(f"{self.project}/.claude/settings.json", json.dumps(settings))
        result = self.run_tool("-p", "hello")
        # The pretend sign-in is refused by Anthropic, which shows that Claude did get through to it
        self.assertIn("401", result.stdout + result.stderr)
        saw = self.read(f"{self.project}/hook-saw").splitlines()
        for name in off:
            self.assertIn(f"{name}=1", saw)
        asked = {line.split()[2] for line in self.run_tool("log").stdout.splitlines()}
        self.assertIn("api.anthropic.com", asked)
        self.assertLessEqual(asked, {"api.anthropic.com", "platform.claude.com", "claude.ai"})

    # 6. Closed network

    def test_6_everything_else_is_blocked_until_allowed(self):
        ask = "curl -s -o /dev/null -m 20 -w '%{http_connect} %{http_code}\\n' https://example.com"
        blocked = self.inside(ask)
        self.assertIn("403 000", blocked.stdout)
        self.assertIn("example.com (not on the list)", blocked.stderr)
        for bad in ("192.168.1.1", "https://example.com", "com", "a b.com", "*"):
            self.assertEqual(self.run_tool("allow", bad).returncode, 1, bad)
        self.assertEqual(self.run_tool("allow", "Example.com").returncode, 0)
        self.assertIn("example.com", self.run_tool("allow").stdout)
        self.assertNotIn("403", self.inside(ask).stdout)
        self.assertIn("403", self.inside(ask, cwd=f"{self.home}/projects/first").stdout)
        self.assertEqual(self.run_tool("block", "example.com").returncode, 0)
        self.assertIn("403", self.inside(ask).stdout)

    def test_6_no_way_around_the_guard(self):
        # A server at home: this computer, on every address it has
        server = socket.create_server(("0.0.0.0", 0))
        self.addCleanup(server.close)
        port = server.getsockname()[1]
        connected = []

        def accept():
            try:
                while True:
                    connected.append(server.accept())
            except OSError:
                pass

        threading.Thread(target=accept, daemon=True).start()
        found = subprocess.run(["hostname", "-I"], capture_output=True, text=True, check=True).stdout.split()
        addresses = [address for address in found if ":" not in address] + ["127.0.0.1"]
        for address in addresses:
            socket.create_connection((address, port), 3).close()
        time.sleep(0.2)
        self.assertEqual(len(connected), len(addresses))
        tries = "\n".join(
            f"curl -s -m 3 --noproxy '*' http://{a}:{port}; curl -s -m 3 http://{a}:{port}; curl -s -m 3 https://{a}:{port}"
            for a in [*addresses, "10.0.2.2", "host.docker.internal", "host.containers.internal"]
        )
        result = self.inside(
            f"{tries}\n"
            "curl -s -m 3 --noproxy '*' -k https://1.1.1.1 && echo REACHED\n"
            "curl -s -m 3 -k https://1.1.1.1 && echo REACHED\n"
            "getent hosts example.com && echo REACHED\n"
            "curl -s -m 5 -k --connect-to example.com:443:pypi.org:443 https://example.com && echo REACHED\n"
            "echo tried"
        )
        self.assertIn("tried", result.stdout)
        self.assertNotIn("REACHED", result.stdout)
        self.assertEqual(len(connected), len(addresses))

    # 7. No way up

    def test_7_no_administrator_powers(self):
        result = self.inside(
            "id -u; grep -E 'Cap(Eff|Prm|Bnd)|NoNewPrivs' /proc/self/status\n"
            "echo x > /etc/passwd; echo x > /etc/claude-code/managed-settings.json; echo x > /usr/local/bin/claude\n"
            "mount -t tmpfs none /mnt; su -c id < /dev/null; ls /dev/sd* /dev/nvme*; command -v docker podman sudo\n"
            "find / -name '*.sock' -not -path '/proc/*' 2>/dev/null; echo end"
        )
        lines = result.stdout.split("\n")
        self.assertEqual(lines[0], str(os.getuid()))
        self.assertEqual(
            [line.split()[-1].strip("0") for line in lines[1:5]], ["", "", "", "1"], result.stdout
        )
        self.assertEqual("".join(lines[5:]), "end", result.stdout)

    def test_7_git_cannot_be_used_to_run_things_outside(self):
        subprocess.run(["git", "init", "-q", self.project], check=True)
        config = self.read(f"{self.project}/.git/config")
        result = self.inside(
            "echo x > .git/hooks/pre-commit; echo x >> .git/config; git config core.fsmonitor /x; mv .git old\n"
            "echo hi > file; git add file; git commit -qm works; git log --oneline"
        )
        self.assertIn("works", result.stdout, result.stderr)
        self.assertEqual(self.read(f"{self.project}/.git/config"), config)
        self.assertFalse(os.path.exists(f"{self.project}/.git/hooks/pre-commit"))
        self.assertNotIn("WARNING", result.stderr)

    def test_7_new_git_settings_give_a_warning(self):
        subprocess.run(["git", "init", "-q", self.project], check=True)
        self.write(f"{self.project}/module/.git", "gitdir: ../.git/modules/module\n")
        bare = "mkdir -p {0}/objects {0}/refs; echo 'ref: refs/heads/main' > {0}/HEAD; echo x > {0}/config"
        for script, named, undo in (
            ("echo quiet > file; echo x > module/.git", None, None),
            ("git init -q lib; echo x > lib/.git/hooks/post-checkout", "lib/.git/hooks/post-checkout", None),
            ("echo ../evil > .git/commondir", ".git/commondir", ".git/commondir"),
            (bare.format("odd-name"), "odd-name/config", None),
            (bare.format("linked") + "; echo x > plain; ln -sf ../plain linked/config", "linked/config", "linked/HEAD"),
            ("echo 'gitdir: x' > odd-name/.git", "odd-name/.git", None),
        ):
            with self.subTest(script):
                errors = self.inside(script).stderr
                if named:
                    self.assertIn("WARNING", errors)
                    self.assertRegex(errors, f"(?m)^  {re.escape(named)}$")
                else:
                    self.assertNotIn("WARNING", errors)
                if undo:
                    os.remove(f"{self.project}/{undo}")

    def test_7_warning_comes_later_when_a_session_was_cut_off(self):
        env = {**self.env, "CLAUDE_BOX_TEST": "1"}
        tool = subprocess.Popen(
            [self.tool, "shell"], cwd=self.project, env=env, stdin=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True
        )
        tool.stdin.write("git init -q lib; touch ready; sleep 60\n")
        tool.stdin.close()
        end = time.time() + 60
        while not os.path.exists(f"{self.project}/ready") and time.time() < end:
            time.sleep(0.1)
        tool.kill()
        tool.wait()
        self.assertIn("lib/.git/config", self.inside("true").stderr)
        self.assertNotIn("WARNING", self.inside("true").stderr)
        self.assertEqual(self.leftovers(), [])

    # 8. Fails closed

    def assert_not_started(self, shim):
        self.write(f"{self.project}/.env", MARKER)
        result = self.inside("touch started; echo started; cat .env", env=self.shim(shim))
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("started", result.stdout)
        self.assertNotIn(MARKER, result.stdout)
        self.assertFalse(os.path.exists(f"{self.project}/started"))
        self.assertRegex(result.stderr, "(?i)claude was not started|claude wasn't started")
        self.assertEqual(self.leftovers(), [])

    def test_8_does_not_start_with_a_network(self):
        self.assert_not_started("if 'none' in args: i = args.index('none'); del args[i - 1 : i + 1]")

    def test_8_does_not_start_with_a_readable_secret(self):
        self.assert_not_started(
            "i = [n for n, a in enumerate(args) if a.endswith('/.env,readonly')]\nif i: del args[i[0] - 1 : i[0] + 1]"
        )

    def test_8_does_not_start_without_the_list_of_secrets(self):
        self.assert_not_started(
            "i = [n for n, a in enumerate(args) if 'claude-box/hidden' in a]\nif i: del args[i[0] - 1 : i[0] + 1]"
        )

    def test_8_does_not_start_without_the_guard(self):
        self.assert_not_started("if '--entrypoint' in args: sys.exit(1)")

    def test_8_does_not_start_with_a_guard_that_lets_everything_through(self):
        open_guard = (
            "import socket;s=socket.socket(socket.AF_UNIX);s.bind('/net/guard');s.listen()\n"
            "while 1:c=s.accept()[0];c.recv(999);c.send(b'HTTP/1.1 200 OK\\r\\n\\r\\n')"
        )
        self.assert_not_started(
            f"if '--entrypoint' in args: args[args.index('/usr/local/lib/claude-box/proxy.py') :] = ['-c', {open_guard!r}]"
        )

    def test_8_does_not_start_with_powers(self):
        self.assert_not_started("if 'no-new-privileges' in args: i = args.index('no-new-privileges'); del args[i - 1 : i + 1]")

    def test_8_closed_folder_stops_the_start(self):
        os.makedirs(f"{self.project}/closed")
        os.chmod(f"{self.project}/closed", 0)
        self.addCleanup(os.chmod, f"{self.project}/closed", stat.S_IRWXU)
        self.assertNotIn("started", self.inside("echo started").stdout)

    # 9. Easy to clean up

    def test_9_lost_connection_leaves_nothing_running(self):
        pid, screen = pty.fork()
        if pid == 0:
            os.chdir(self.project)
            os.execve(self.tool, ["claude-box", "shell"], self.env)
        seen = b""
        end = time.time() + 60
        while b"READY-2" not in seen and time.time() < end:
            if select.select([screen], [], [], 0.5)[0]:
                seen += os.read(screen, 65536)
            if b"$ " in seen and b"READY" not in seen:
                os.write(screen, b"echo READY-$((1+1))\n")
        self.assertIn(b"READY-2", seen)
        self.assertEqual(len(self.leftovers()), 2)
        os.kill(pid, signal.SIGHUP)
        os.waitpid(pid, 0)
        self.assertEqual(self.leftovers(), [])
        self.assertEqual([f for f in os.listdir(f"{self.home}/.local/share/claude-box") if f.startswith("session")], [])

    def test_9_forget_deletes_this_projects_history_only(self):
        self.inside("echo chat > ~/history")
        self.inside("echo chat > ~/history", cwd=f"{self.home}/projects/first")
        self.assertEqual(self.run_tool("forget").returncode, 1)
        self.assertEqual(self.run_tool("forget", "--yes").returncode, 0)
        self.assertEqual(self.inside("cat ~/history").stdout, "")
        self.assertEqual(self.inside("cat ~/history", cwd=f"{self.home}/projects/first").stdout, "chat\n")

    def test_9_update_builds_a_working_box(self):
        before = self.engine("image", "inspect", f"localhost/claude-box:test-u{os.getuid()}", "--format", "{{.Id}}")
        result = self.run_tool("update", timeout=900)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(result.stderr, r"Done: \d+\.\d+\.\d+")
        after = self.engine("image", "inspect", f"localhost/claude-box:test-u{os.getuid()}", "--format", "{{.Id}}")
        self.assertNotEqual(before, after)

    def test_9_z_uninstall_leaves_nothing_but_the_project(self):
        self.write(f"{self.project}/work", "mine")
        self.inside("echo chat > ~/history")
        self.assertEqual(self.run_tool("uninstall", "--yes").returncode, 0)
        self.assertEqual(self.read(f"{self.project}/work"), "mine")
        self.assertEqual(self.leftovers(), [])
        self.assertNotIn("claude-box-test-", self.engine("volume", "ls", "-q"))
        self.assertNotRegex(self.engine("images", "--format", "{{.Repository}}:{{.Tag}}"), "claude-box:test-")
        left = subprocess.run(["find", self.home, "-name", "*claude-box*"], capture_output=True, text=True, check=True)
        self.assertEqual(re.sub(r"(?m)^" + re.escape(self.home) + "$\n", "", left.stdout), "")


if __name__ == "__main__":
    unittest.main()
