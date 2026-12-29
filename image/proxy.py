#!/usr/bin/env python3
"""The network guard: the only way out of the box.

Listens on a socket file and passes on encrypted connections to allowed sites, and nothing else.
It checks the name that is asked for, that the name doesn't lead to a private address (such as
your home network), and that the connection really asks that site for its certificate.
"""

import asyncio
import ipaddress
import os
import re
import socket
import sys

SELF_TEST = "self-test.invalid"
NAME = re.compile(r"(?=.{1,253}$)([a-z0-9_]([a-z0-9_-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,61}[a-z0-9]")
MAX_HELLO = 65536
TIMEOUT = 20
# Addresses that can lead back to a private one by translation
TRANSLATED = [ipaddress.ip_network(n) for n in ("64:ff9b::/96", "64:ff9b:1::/48", "2002::/16", "2001::/32")]


class Refused(Exception):
    """The reason why a connection isn't allowed."""


def read_rules(paths):
    """The allowed names in these files. One name per line, `*.` in front for everything below it."""
    rules = set()
    for path in paths:
        try:
            with open(path, encoding="utf-8") as lines:
                rules.update(line.split("#")[0].strip().lower() for line in lines)
        except FileNotFoundError:
            continue
    rules.discard("")
    return rules


def is_allowed(host, rules):
    if host in rules:
        return True
    parts = host.split(".")
    return any("*." + ".".join(parts[i:]) in rules for i in range(1, len(parts)))


def is_public(address):
    ip = ipaddress.ip_address(address.split("%")[0])
    if ip.version == 6:
        if ip.ipv4_mapped:
            ip = ip.ipv4_mapped
        elif any(ip in network for network in TRANSLATED):
            return False
    return ip.is_global and not ip.is_multicast and not ip.is_reserved


def parse_target(line):
    """The site in a `CONNECT name:port` line."""
    parts = line.split(" ")
    if len(parts) != 3 or parts[0] != "CONNECT":
        raise Refused("only encrypted connections are allowed")
    host, _, port = parts[1].rpartition(":")
    host = host.lower().removesuffix(".")
    if not NAME.fullmatch(host):
        raise Refused("not a site name")
    if port != "443":
        raise Refused("only port 443 is allowed")
    return host


def server_name(hello):
    """The site name in a TLS ClientHello message (without its 4-byte header)."""

    def take(data, start, size):
        end = start + size
        if end > len(data):
            raise Refused("unreadable start of connection")
        return data[start:end], end

    def block(data, start, length_size):
        size, start = take(data, start, length_size)
        return take(data, start, int.from_bytes(size, "big"))

    _, at = take(hello, 0, 34)  # version and random number
    _, at = block(hello, at, 1)  # session
    _, at = block(hello, at, 2)  # ciphers
    _, at = block(hello, at, 1)  # compression
    extensions, _ = block(hello, at, 2)
    names = []
    at = 0
    while at < len(extensions):
        kind, at = take(extensions, at, 2)
        body, at = block(extensions, at, 2)
        if kind == b"\x00\x00":
            entries, _ = block(body, 0, 2)
            inner = 0
            while inner < len(entries):
                _, inner = take(entries, inner, 1)
                name, inner = block(entries, inner, 2)
                names.append(name)
    if len(names) != 1:
        raise Refused("the connection doesn't say which site it is for")
    return names[0].decode("ascii", "replace").lower()


async def read_hello(reader):
    """Reads the first TLS message. Returns the bytes as they came, and the message."""
    raw = b""
    message = b""
    while True:
        header = await reader.readexactly(5)
        size = int.from_bytes(header[3:5], "big")
        if header[0] != 22 or header[1] != 3 or not size:
            raise Refused("not an encrypted connection")
        body = await reader.readexactly(size)
        raw += header + body
        message += body
        if message[0] != 1 or len(raw) > MAX_HELLO:
            raise Refused("unreadable start of connection")
        if len(message) >= 4 and len(message) >= 4 + int.from_bytes(message[1:4], "big"):
            return raw, message[4 : 4 + int.from_bytes(message[1:4], "big")]


async def pump(reader, writer):
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
        if writer.can_write_eof():
            writer.write_eof()
    except (OSError, asyncio.CancelledError):
        writer.close()


class Guard:
    def __init__(self, rule_files, log_file, port=443):
        self.rule_files = rule_files
        self.log_file = log_file
        self.port = port

    def log(self, result, host, reason=""):
        with open(self.log_file, "a", encoding="utf-8") as log:
            log.write(f"{result}\t{host}\t{reason}\n")

    async def resolve(self, host):
        loop = asyncio.get_running_loop()
        found = await loop.getaddrinfo(host, self.port, type=socket.SOCK_STREAM)
        return [entry[4][0] for entry in found]

    async def open(self, address):
        return await asyncio.open_connection(address, self.port)

    async def connect(self, host):
        try:
            addresses = await asyncio.wait_for(self.resolve(host), TIMEOUT)
        except (OSError, asyncio.TimeoutError):
            raise ConnectionError(f"can't find {host}") from None
        if not addresses or not all(is_public(address) for address in addresses):
            raise Refused("it leads to a private address")
        for address in sorted(addresses, key=lambda a: ":" in a):
            try:
                return await asyncio.wait_for(self.open(address), TIMEOUT)
            except (OSError, asyncio.TimeoutError):
                continue
        raise ConnectionError(f"can't reach {host}")

    async def handle(self, reader, writer):
        host = "?"
        remote = None
        try:
            head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), TIMEOUT)
            line = head.split(b"\r\n")[0].decode("ascii", "replace")
            host = re.sub(r"[^a-z0-9._:/ -]", "?", " ".join(line.split(" ")[1:2]).lower())[:200]
            host = parse_target(line)
            if not is_allowed(host, read_rules(self.rule_files)):
                raise Refused("not on the list")
            remote = await self.connect(host)
            writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
            await writer.drain()
            raw, hello = await asyncio.wait_for(read_hello(reader), TIMEOUT)
            if server_name(hello) != host:
                raise Refused("it asks for a different site than it says")
            self.log("allowed", host)
            remote[1].write(raw)
            await asyncio.gather(pump(reader, remote[1]), pump(remote[0], writer))
        except Refused as reason:
            if host != SELF_TEST:
                self.log("blocked", host, reason)
            if remote is None:
                text = f"claude-box blocked {host}: {reason}\n".encode()
                writer.write(b"HTTP/1.1 403 Blocked by claude-box\r\nContent-Length: %d\r\n\r\n%s" % (len(text), text))
        except ConnectionError as reason:
            self.log("failed", host, reason)
            if remote is None:
                writer.write(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
        except (OSError, asyncio.TimeoutError, asyncio.IncompleteReadError, asyncio.LimitOverrunError):
            pass
        finally:
            for end in (writer, remote and remote[1]):
                if end:
                    end.close()


async def main(socket_file, log_file, rule_files):
    guard = Guard(rule_files, log_file)
    guard.log("started", "-")
    # Give the socket its final name only once it answers
    server = await asyncio.start_unix_server(guard.handle, socket_file + ".new")
    os.rename(socket_file + ".new", socket_file)
    async with server:
        await server.serve_forever()


if __name__ == "__main__":
    asyncio.run(main(sys.argv[1], sys.argv[2], sys.argv[3:]))
