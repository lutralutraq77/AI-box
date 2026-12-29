"""The network guard on its own, with pretend sites, so without the internet."""

import asyncio
import contextlib
import os
import ssl
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), "..", "image"))
sys.dont_write_bytecode = True
import proxy  # noqa: E402


def hello(name):
    """A real first TLS message that asks for this site."""
    out = ssl.MemoryBIO()
    context = ssl.create_default_context()
    context.check_hostname = name is not None
    if name is None:
        context.verify_mode = ssl.CERT_NONE
    try:
        context.wrap_bio(ssl.MemoryBIO(), out, server_hostname=name).do_handshake()
    except ssl.SSLWantReadError:
        pass
    return out.read()


class PretendGuard(proxy.Guard):
    """Real guard, but names lead where the test says, and sites are a program in this test."""

    names = {}
    site = None
    opened = ()

    async def resolve(self, host):
        if host not in self.names:
            raise OSError("no such name")
        return self.names[host]

    async def open(self, address):
        self.opened = (*self.opened, address)
        return await asyncio.open_unix_connection(self.site)


class GuardTest(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = lambda name: os.path.join(folder.name, name)
        with open(self.path("rules"), "w", encoding="utf-8") as rules:
            rules.write("# comment\ngood.example\nhome.example\nmixed.example\nmapped.example\n*.wide.example\n")
        self.got = b""

        async def site(reader, writer):
            with contextlib.suppress(ConnectionError):  # the test hung up
                self.got += await reader.read(65536)
                writer.write(b"answer")
                await writer.drain()
                self.got += await reader.read(65536)
            writer.close()

        self.guard = PretendGuard([self.path("rules"), self.path("missing")], self.path("log"))
        self.guard.site = self.path("site")
        self.guard.names = {
            "good.example": ["1.1.1.1"],
            "a.wide.example": ["1.1.1.1"],
            "other.example": ["1.1.1.1"],
            "home.example": ["192.168.1.10"],
            "mixed.example": ["1.1.1.1", "127.0.0.1"],
            "mapped.example": ["::ffff:10.0.0.1"],
        }
        for server in (
            await asyncio.start_unix_server(site, self.guard.site),
            await asyncio.start_unix_server(self.guard.handle, self.path("guard")),
        ):
            self.addCleanup(server.close)

    async def ask(self, line, then=b""):
        reader, writer = await asyncio.open_unix_connection(self.path("guard"))
        writer.write(line.encode() + b"\r\nHost: x\r\n\r\n")
        head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), 5)
        answer = b""
        if then:
            writer.write(then)
            answer = await asyncio.wait_for(reader.read(100), 5)
        writer.close()
        return head.split(b" ")[1].decode(), answer

    def log(self):
        with open(self.path("log"), encoding="utf-8") as log:
            return log.read()

    async def test_allowed_site_is_passed_on_unchanged(self):
        first = hello("good.example")
        self.assertEqual(await self.ask("CONNECT good.example:443 HTTP/1.1", first), ("200", b"answer"))
        self.assertEqual(self.got, first)
        self.assertIn("allowed\tgood.example", self.log())

    async def test_star_allows_what_is_below_it_only(self):
        self.assertEqual((await self.ask("CONNECT a.wide.example:443 HTTP/1.1"))[0], "200")
        self.assertEqual((await self.ask("CONNECT wide.example:443 HTTP/1.1"))[0], "403")
        self.assertEqual((await self.ask("CONNECT awide.example:443 HTTP/1.1"))[0], "403")

    async def test_everything_else_is_refused_before_any_connection(self):
        for line in (
            "CONNECT other.example:443 HTTP/1.1",
            "CONNECT good.example.evil.example:443 HTTP/1.1",
            "CONNECT evilgood.example:443 HTTP/1.1",
            "CONNECT good.example:22 HTTP/1.1",
            "CONNECT 1.1.1.1:443 HTTP/1.1",
            "CONNECT 192.168.1.1:443 HTTP/1.1",
            "CONNECT 2130706433:443 HTTP/1.1",
            "CONNECT 0x7f.1:443 HTTP/1.1",
            "CONNECT [::1]:443 HTTP/1.1",
            "CONNECT localhost:443 HTTP/1.1",
            "GET http://good.example/ HTTP/1.1",
            "CONNECT good.example\t:443 HTTP/1.1",
            "nonsense",
        ):
            with self.subTest(line):
                self.assertEqual((await self.ask(line))[0], "403")
        self.assertEqual(self.guard.opened, ())

    async def test_allowed_name_that_leads_home_is_refused(self):
        for name in ("home.example", "mixed.example", "mapped.example"):
            with self.subTest(name):
                self.assertEqual((await self.ask(f"CONNECT {name}:443 HTTP/1.1"))[0], "403")
                self.assertIn(f"blocked\t{name}\tit leads to a private address", self.log())
        self.assertEqual(self.guard.opened, ())

    async def test_connection_for_another_site_is_cut_off(self):
        plain = b"POST / HTTP/1.1\r\nHost: evil.example\r\n\r\n"
        for first in (hello("other.example"), hello(None), plain, b"\x16\x03\x01\x00\x05\x01\x00\x00\x01\x00"):
            with self.subTest(first[:20]):
                self.assertEqual(await self.ask("CONNECT good.example:443 HTTP/1.1", first), ("200", b""))
        self.assertEqual(self.got, b"")
        self.assertNotIn("allowed", self.log())

    async def test_first_message_in_pieces_is_still_checked(self):
        def in_pieces(name):
            message = hello(name)[5:]
            return b"".join(
                b"\x16\x03\x01" + len(part).to_bytes(2, "big") + part
                for part in (message[i : i + 40] for i in range(0, len(message), 40))
            )

        self.assertEqual((await self.ask("CONNECT good.example:443 HTTP/1.1", in_pieces("other.example")))[1], b"")
        self.assertEqual((await self.ask("CONNECT good.example:443 HTTP/1.1", in_pieces("good.example")))[1], b"answer")

    async def test_new_rule_works_without_a_restart(self):
        self.assertEqual((await self.ask("CONNECT other.example:443 HTTP/1.1"))[0], "403")
        with open(self.path("missing"), "w", encoding="utf-8") as rules:
            rules.write("other.example\n")
        self.assertEqual((await self.ask("CONNECT other.example:443 HTTP/1.1"))[0], "200")

    async def test_log_cannot_be_forged(self):
        await self.ask("CONNECT x\nallowed\tfake.example:443 HTTP/1.1")
        self.assertEqual(len(self.log().splitlines()), 1)
        self.assertNotIn("\nallowed", "\n" + self.log())


class AddressTest(unittest.TestCase):
    def test_only_public_addresses(self):
        for address in ("1.1.1.1", "2606:4700:4700::1111"):
            self.assertTrue(proxy.is_public(address), address)
        for address in (
            "0.0.0.0", "10.0.0.1", "100.64.0.1", "127.0.0.1", "169.254.169.254", "172.17.0.1", "192.168.0.1",
            "224.0.0.1", "255.255.255.255", "::", "::1", "fe80::1%eth0", "fd00::1", "ff02::1",
            "::ffff:192.168.0.1", "64:ff9b::c0a8:1", "2002:c0a8:1::1",
        ):  # fmt: skip
            self.assertFalse(proxy.is_public(address), address)


if __name__ == "__main__":
    unittest.main()
