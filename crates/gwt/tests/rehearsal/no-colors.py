#!/usr/bin/env python3
"""Runs a tool in a terminal that never answers which colors it has.

    no-colors.py <tool> [<argument>…]

gwt answers, but a tool waits only a moment for it. When the answer comes too
late, Codex draws lines around its input line instead of a shade."""

import fcntl
import os
import pty
import re
import select
import signal
import sys
import termios
import tty

ASK = re.compile(rb"\x1b\]1[01];\?(\x07|\x1b\\)")
# The beginning of one: the rest comes with the next read.
BEGUN = re.compile(rb"\x1b(\](1([01](;(\?\x1b?)?)?)?)?)?\Z")
kept = b""
pid, fd = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])


def size(*_):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, fcntl.ioctl(0, termios.TIOCGWINSZ, b"\0" * 8))


size()
signal.signal(signal.SIGWINCH, size)
signal.signal(signal.SIGTERM, lambda *_: os.kill(pid, signal.SIGTERM))
tty.setraw(0)
while True:
    ready, _, _ = select.select([0, fd], [], [])
    try:
        if fd in ready:
            said = os.read(fd, 65536)
            if not said:
                break
            said = ASK.sub(b"", kept + said)
            begun = BEGUN.search(said)
            kept = begun[0] if begun else b""
            os.write(1, said[:len(said) - len(kept)])
        if 0 in ready:
            keys = os.read(0, 65536)
            if not keys:
                break
            os.write(fd, keys)
    except OSError:
        break
_, code = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(code) & 255)
