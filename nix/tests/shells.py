"""Shells over the hub's WebSockets, as the app opens them, with the real
`login` and the real Incus. Runs as root in the VM of modules.nix:

    shell-test CHECK

Times are taken on the VM's own clock. Nothing typed here may end up in a log,
which the last check looks for."""

import contextlib
import json
import os
import re
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request

import websocket

ADDR = "127.0.0.1:8484"
STATE = "/var/lib/incus-ui"
TOTP_SECRET = "/root/totp-secret"
LOGIN = json.load(open("/root/login.json"))  # username, password
HOST = open("/root/host-id").read()
TOKEN = open("/root/token").read()

# Typed and shown in every kind of shell; `shown` is worked out by the shell.
TYPED = "typed-7c1e"
SHOWN = "shown-31774"
MARK = f": {TYPED}; echo shown-$((0x7c1e))"

ANSI = re.compile(
    rb"\x1b\[[0-9;?>=]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[()][0-9A-B]|\x1b[=>78M]|\r"
)


def sh(command, exits=(0,)):
    """What `command` prints. It must exit with one of `exits`."""
    # The journal's export format has raw bytes: the length of a binary field.
    done = subprocess.run(
        command, shell=True, encoding="utf-8", errors="replace", capture_output=True
    )
    assert done.returncode in exits, f"{command}: {done.returncode} {done.stderr}{done.stdout}"
    return done.stdout


def line(pattern, text):
    """The line of `text` that is all `pattern`."""
    found = re.search(rf"^{pattern}$", text, re.MULTILINE)
    assert found, f"no {pattern!r} in {text!r}"
    return found


def wait(what, seconds, found, start=None):
    """Poll until `found()`; gives the seconds it took, since `start` if given."""
    start = time.monotonic() if start is None else start
    while True:
        done = found()
        took = time.monotonic() - start
        if done:
            print(f"{what}: {took:.2f} s")
            return took
        assert took < seconds, f"{what}: not within {seconds} s"
        time.sleep(0.05)


def gone(pid):
    return not os.path.exists(f"/proc/{pid}")


def running(command):
    return sh(f"pgrep -xf '{command}'", exits=(0, 1)).split()


def printed(pid):
    """The bytes it has written so far."""
    return int(line(r"wchar: (\d+)", open(f"/proc/{pid}/io").read())[1])


def api(method, path, body=None, token=TOKEN):
    request = urllib.request.Request(
        f"http://{ADDR}/api/v1{path}",
        method=method,
        data=None if body is None else json.dumps(body).encode(),
        headers={"authorization": f"Bearer {token}", "content-type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=60) as answer:
        text = answer.read()
        return json.loads(text) if text else None


def new_code():
    """A TOTP code of a step in which none was used yet."""
    time.sleep(30 - time.time() % 30 + 0.5)
    return sh(f"totp-code {TOTP_SECRET}").strip()


def reauth():
    api("POST", "/auth/reauth", {"totp": new_code()})


def stay_fresh():
    """The VM may be slow enough for the ten minutes to pass between checks."""
    if not api("GET", "/auth/me")["fresh"]:
        reauth()


def host_state():
    return [h["status"]["state"] for h in api("GET", "/hosts")]


class Client(websocket.WebSocket):
    """The hub closes the connection right after its Close. On a slow VM the
    answers to its earlier pings, and to the Close, then have nowhere to go."""

    def pong(self, *args, **kwargs):
        with contextlib.suppress(ConnectionError):
            super().pong(*args, **kwargs)

    def send_close(self, *args, **kwargs):
        with contextlib.suppress(ConnectionError):
            super().send_close(*args, **kwargs)


class Shell:
    def __init__(self, path, token=TOKEN, host=HOST, open=True, buffer=None):
        path += ("&" if "?" in path else "?") + "cols=200&rows=24"
        self.ws = websocket.create_connection(
            f"ws://{ADDR}/api/v1/hosts/{host}/{path}",
            header=[f"Authorization: Bearer {token}"],
            timeout=60,
            class_=Client,
            sockopt=[(socket.SOL_SOCKET, socket.SO_RCVBUF, buffer)] if buffer else [],
        )
        self.raw = b""
        self.runs = 0
        if open:
            assert self.next() == {"type": "opened"}

    def next(self, limit=None):
        """Output as bytes, a message as a dict, a Close as its code."""
        while True:
            # The hub's pings come through as well, so that they don't keep
            # this waiting for ever. The library answers them.
            opcode, data = self.ws.recv_data(control_frame=True)
            if opcode != websocket.ABNF.OPCODE_PING:
                break
            assert limit is None or time.monotonic() < limit, f"nothing after {self.raw[-500:]!r}"
        if opcode == websocket.ABNF.OPCODE_BINARY:
            return data
        if opcode == websocket.ABNF.OPCODE_TEXT:
            return json.loads(data)
        assert opcode == websocket.ABNF.OPCODE_CLOSE, opcode
        return int.from_bytes(data[:2], "big")

    def type(self, text):
        self.ws.send_binary(text.encode())

    def resize(self, cols, rows):
        self.ws.send(json.dumps({"type": "resize", "cols": cols, "rows": rows}))

    def until(self, pattern):
        """The output up to `pattern`, without escape sequences."""
        limit = time.monotonic() + 60
        while True:
            clean = ANSI.sub(b"", self.raw)
            if found := re.search(pattern.encode(), clean):
                self.raw = clean[found.end() :]
                return clean[: found.start()].decode(errors="replace")
            more = self.next(limit)
            assert isinstance(more, bytes), f"{more} instead of {pattern!r} after {clean[-500:]!r}"
            self.raw += more

    def run(self, command):
        """What `command` prints, after its echo."""
        self.runs += 1
        self.type(f"{command}; echo end-$(({self.runs} + 1000))\n")
        return self.until(f"end-{self.runs + 1000}\n")

    def wake(self):
        """A console shows nothing until someone types, and Incus drops what is
        typed before its own side is ready, some time after `opened`."""
        self.ws.settimeout(1)

        def answers():
            self.type("\n")
            try:
                self.raw += self.next()
            except websocket.WebSocketTimeoutException:
                return False
            return True

        wait("a prompt on the console", 20, answers)
        self.ws.settimeout(60)

    def end(self):
        """The last message, skipping output, and then Close 1000."""
        while isinstance(last := self.next(), bytes):
            pass
        assert isinstance(last, dict), last
        assert self.next() == 1000
        return last

    def refused(self):
        last = self.end()
        assert last["type"] == "error", last
        return last["code"]

    def pid(self):
        """The shell's pid, on the host."""
        return int(line(r"pid-(\d+)", self.run("echo pid-$$"))[1])

    def close(self):
        """Gives the time before: this waits up to 3 s for the hub's answer."""
        start = time.monotonic()
        self.ws.close()
        return start


def sizes(shell, cols, rows):
    shell.resize(cols, rows)
    # The size reaches the terminal on a way of its own.
    wait("resize", 10, lambda: f"\n{rows} {cols}\n" in shell.run("stty size"))


def pts_sessions():
    sessions = json.loads(sh("loginctl list-sessions --json=short"))
    return [s for s in sessions if (s.get("tty") or "").startswith("pts")]


def check_fresh_code():
    opened = "journalctl -u incus-ui-agent -g 'host shell .* opened' -q"
    sh(f"sudo -u incus-ui sqlite3 {STATE}/incus-ui.db 'UPDATE sessions SET fresh_until = 0'")
    for host in [HOST, "nope"]:
        assert Shell("shell", host=host, open=False).refused() == "reauth_required"
    assert not sh(opened, exits=(1,))
    reauth()
    Shell("shell").close()
    assert sh(opened)


def check_host():
    stay_fresh()
    wait("no session from before", 15, lambda: not pts_sessions())
    shell = Shell("shell")
    # `login` prints this itself, before there is a shell.
    before = shell.until("motd of the test\n")
    assert not before.strip(), before
    out = shell.run("id -un; tty; cat /proc/self/cgroup")
    line("root", out)
    tty = line(r"/dev/(pts/\d+)", out)[1]
    line(r"0::/user\.slice/\S+\.scope", out)
    line(SHOWN, shell.run(MARK))
    sizes(shell, 101, 37)
    pid = shell.pid()

    sessions = pts_sessions()
    print("while it is open:", sessions)
    assert [(s["user"], s["tty"]) for s in sessions] == [("root", tty)]
    closed = shell.close()
    # Well before the agent kills what ignores the hangup, after 10 s.
    wait("the shell after a close", 8, lambda: gone(pid), closed)
    wait("its login session after a close", 15, lambda: not pts_sessions(), closed)

    shell = Shell("shell")
    typed = time.monotonic()
    shell.type("exit 3\n")
    # `login` always exits with 0, so there is no code to tell.
    assert shell.end() == {"type": "exit", "code": None}
    wait("the login session after an exit", 15, lambda: not pts_sessions(), typed)


def check_survivors():
    stay_fresh()
    tmux = Shell("shell")
    tmux.type("tmux new-session -s keep\n")
    tmux.until(r"\[keep\]")
    tmux.type("echo in-$((40 + 2))-tmux\n")
    tmux.until("in-42-tmux")

    shell = Shell("shell")
    shell.run("nohup sleep 4242 >/dev/null 2>&1 & true")
    pid = shell.pid()
    shell.type("trap '' HUP; while :; do :; done\n")

    def ignores_hangup():
        status = open(f"/proc/{pid}/status").read()
        return int(re.search(r"SigIgn:\s*(\w+)", status)[1], 16) & 1

    wait("the trap", 20, ignores_hangup)
    tmux.close()
    closed = shell.close()
    took = wait("a shell that ignores the hangup", 30, lambda: gone(pid), closed)
    # The agent's limit is 10 s. Sooner, and it was the hangup after all.
    assert took > 9, took
    log = sh("journalctl -u incus-ui-agent -o cat")
    assert re.search(rf"WARN .*killed process {pid},", ANSI.sub(b"", log.encode()).decode()), log

    def both_live():
        sh("tmux has-session -t keep")
        assert "in-42-tmux" in sh("tmux capture-pane -p -t keep")
        assert running("sleep 4242")

    both_live()
    sh("systemctl restart incus-ui-agent")
    both_live()
    wait("online again", 60, lambda: host_state() == ["online"])
    both_live()
    print("with tmux and the job left:", pts_sessions())
    killed = time.monotonic()
    sh("tmux kill-server; pkill -xf 'sleep 4242'")
    wait("the login sessions once those have ended", 15, lambda: not pts_sessions(), killed)


def check_logout():
    token = api("POST", "/auth/login", LOGIN | {"totp": new_code(), "bearer": True})["token"]
    # One client reads, the other has stopped while its shell prints.
    reads = Shell("shell", token)
    stuck = Shell("shell", token, buffer=4096)
    pids = [reads.pid(), stuck.pid()]
    stuck.type("yes\n")
    wait("yes", 10, lambda: running("yes"))
    [yes] = map(int, running("yes"))

    def stands_still():
        before = printed(yes)
        time.sleep(3)
        return printed(yes) == before

    # All that was printed since fills the way to the client, up to `yes`.
    wait("yes can't print any more", 60, stands_still)
    pids.append(yes)
    assert not any(map(gone, pids)), pids
    start = time.monotonic()
    api("POST", "/auth/logout", token=token)
    wait("both shells after a logout", 2, lambda: all(map(gone, pids)), start)
    while isinstance(last := reads.next(), bytes):
        pass
    assert last == 1008, last


def check_instance():
    shell = Shell("instances/web/shell?kind=exec")
    line(SHOWN, shell.run(MARK))
    line("0", shell.run("id -u"))
    sizes(shell, 101, 37)
    shell.type("exit 7\n")
    assert shell.end() == {"type": "exit", "code": 7}

    # The hub kills what runs in the shell when the app goes away.
    shell = Shell("instances/web/shell?kind=exec")
    shell.type("sleep 12345\n")
    wait("a program in the instance", 20, lambda: running("sleep 12345"))
    closed = shell.close()
    wait("that program after a close", 20, lambda: not running("sleep 12345"), closed)


def check_unread():
    """Incus pings its sockets every 10 s, and the agent doesn't read them while
    the output waits."""
    last = 1_000_000
    shell = Shell("instances/web/shell?kind=exec", buffer=4096)
    shell.run(f"stty -opost; seq 1 {last} > /root/numbers")
    program = "cat /root/numbers"
    shell.type(f"{program}; exit 5\n")
    wait("the program", 20, lambda: running(program))
    for _ in range(4):
        time.sleep(5)
        # The host isn't held up.
        assert host_state() == ["online"]
        other = Shell("instances/web/shell?kind=exec")
        other.run("true")
        other.close()
    assert running(program), "all the output went somewhere"
    start = time.monotonic()
    shell.ws.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1 << 20)
    out = [shell.raw]
    while isinstance(more := shell.next(), bytes):
        out.append(more)
    assert more == {"type": "exit", "code": 5}, more
    took = time.monotonic() - start
    out = b"".join(out)
    print(f"{len(out)} bytes that waited for 20 s: {took:.2f} s")
    numbers = "".join(f"{n}\n" for n in range(1, last + 1)).encode()
    assert numbers in out, out[:500]


def check_console():
    first = Shell("instances/web/shell?kind=console")
    first.wake()
    line(SHOWN, first.run(MARK))
    busy = Shell("instances/web/shell?kind=console", open=False)
    assert busy.refused() == "console_busy"
    # The first one didn't notice.
    first.run("true")
    second = Shell("instances/web/shell?kind=console&force=true")
    print("the console that was taken over:", first.end())
    second.wake()
    second.run("true")
    closed = second.close()

    def free():
        third = Shell("instances/web/shell?kind=console", open=False)
        answer = third.next()
        third.close()
        assert answer == {"type": "opened"} or answer["code"] == "console_busy", answer
        return answer == {"type": "opened"}

    wait("a console after a close", 20, free, closed)


def check_refusals():
    sh("incus exec web -- busybox mv /bin/sh /bin/no-sh")
    shell = Shell("instances/web/shell?kind=exec", open=False)
    first = shell.next()
    code = first["code"] if first["type"] == "error" else shell.refused()
    assert code == "no_shell", code
    sh("incus stop --force web")
    for kind in ["exec", "console"]:
        shell = Shell(f"instances/web/shell?kind={kind}", open=False)
        assert shell.refused() == "not_running", kind
    shell = Shell("instances/none/shell?kind=exec", open=False)
    assert shell.refused() == "not_found"


def check_logs():
    hub = sh("journalctl -u incus-ui -o cat")
    hub = ANSI.sub(b"", hub.encode()).decode()
    for kind in ["host", "exec", "console"]:
        assert re.search(rf'shell opened kind="{kind}" host="node1"', hub), kind
        assert re.search(rf'shell closed kind="{kind}" host="node1"', hub), kind
    ip = 'ip="127.0.0.1"'
    refused = rf'shell refused kind="host" host_id="nope" session=1 {ip} error="reauth_required"'
    assert re.search(refused, hub), hub
    assert re.search(rf'shell closed kind="host" .*{ip} .*error="session_ended"', hub), hub

    # With every field of every line, not only the hub's and the agent's.
    everything = sh("journalctl --output=export --all")
    assert "host shell" in everything
    for secret in [TYPED, SHOWN, "in-42-tmux", TOKEN]:
        assert secret not in everything, f"{secret} is in the journal"
        # 1 is "not found"; a directory that can't be read gives 2.
        sh(f"grep -rlF -e {secret} {STATE} /var/lib/incus-ui-agent", exits=(1,))


if __name__ == "__main__":
    start = time.monotonic()
    globals()[f"check_{sys.argv[1]}"]()
    print(f"{sys.argv[1]}: {time.monotonic() - start:.0f} s in all")
