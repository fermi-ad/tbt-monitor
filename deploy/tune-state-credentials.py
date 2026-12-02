#!/usr/bin/env python3
"""Create credentials for one loopback Redis 8 instance."""

import argparse
import hashlib
import secrets
from pathlib import Path


KEY_PATTERN = "{DR:TUNE:STATE:v1}:*"
READ = ("ping", "client|setinfo", "get", "getrange", "hget", "hmget", "zrevrange")
WRITE = (
    "set",
    "del",
    "unlink",
    "hset",
    "hdel",
    "zadd",
    "zrem",
    "persist",
    "exists",
    "strlen",
    "watch",
    "unwatch",
    "multi",
    "exec",
    "discard",
    "waitaof",
)


def acl_rule(user, password, commands, key_access=""):
    digest = hashlib.sha256(password.encode("ascii")).hexdigest()
    tokens = ["user", user, "reset", "on", f"#{digest}", "-@all"]
    if key_access:
        tokens.append(f"{key_access}{KEY_PATTERN}")
    tokens.extend(f"+{command}" for command in commands)
    return " ".join(tokens)


def write_secret(directory, name, content):
    path = directory / name
    with path.open("x", encoding="ascii") as secret:
        secret.write(content + "\n")
    # Each file is mounted separately in a container. The private parent
    # directory protects its contents on the host across different service UIDs.
    path.chmod(0o444)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new private credential directory")
    parser.add_argument("--port", type=int, default=6392)
    args = parser.parse_args()
    if not 1024 <= args.port <= 65535:
        parser.error("--port must be in 1024–65535")

    args.directory.mkdir(mode=0o700)
    writer, reader, health = (secrets.token_hex(32) for _ in range(3))
    rules = [
        # Redis 7 rechecks permissions as the default user while replaying
        # EXEC from the AOF. Keep that identity disabled for client auth.
        f"user default reset off +@all ~{KEY_PATTERN}",
        acl_rule("tune-writer", writer, READ + WRITE, "~"),
        acl_rule("tune-reader", reader, READ, "%R~"),
        acl_rule("tune-health", health, ("ping", "info")),
    ]
    write_secret(args.directory, "users.acl", "\n".join(rules))
    write_secret(args.directory, "writer.url", f"redis://tune-writer:{writer}@127.0.0.1:{args.port}/")
    write_secret(args.directory, "reader.url", f"redis://tune-reader:{reader}@127.0.0.1:{args.port}/")
    write_secret(args.directory, "health.password", health)


if __name__ == "__main__":
    main()
