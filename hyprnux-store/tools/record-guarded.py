#!/usr/bin/env python3
# Dev only. Runs inside a throwaway VM. Never run it on a real machine.
# Records the byte-exact stdout, stderr and stdin traffic of one guarded pacman run.
"""Record one guarded pacman run, byte for byte (dev only).

    record-guarded.py SCENARIOS_JSON CASE OUT_DIR

Runs inside the throwaway recorder-vm only, as root, and refuses anywhere
else: `systemd-detect-virt --vm` must succeed and the host name must be
`recorder-vm`. There is no option to skip either check. It opens no socket
(no network module is imported) and is never installed by a package.

It spawns the case's argv the way the root helper spawns the commit
(`/usr/bin/pacman`, environment cleared to `LC_ALL=C` and `PATH=/usr/bin`,
cwd `/`, umask 022, three pipes, no tty, a new session) and logs, in the
order it reads them, every stdout and stderr chunk, every stdin write, the
close of stdin and the exit, each with its time in ms since the spawn
(`events.jsonl`). Before each stderr read it drains stdout without blocking.

Answers, as the commit guard is designed to give them (this script is not
the guard; the replay test feeds these events to the real one):

- `:: Proceed with installation? [Y/n] ` -> the case's `proceed` (`y` or
  `n`), then close stdin;
- `:: Replace A with R/B? [Y/n] ` for a pair in the case's `replacements`,
  once each -> `y`, stdin stays open;
- any other prompt, or a prompt that is not the next one the case expects
  -> `n`, then close (an unexpected prompt also fails the run).

Only `y\\n` or `n\\n` is ever written, never an empty line, nothing after
the close. Idle watchdog: 120 s without a byte while stdin is open -> close
stdin. Hard limit: 900 s -> SIGINT, then SIGKILL 10 s later.
"""

import base64
import hashlib
import json
import os
import re
import select
import signal
import subprocess
import sys
import time

HOSTNAME = "recorder-vm"
PROCEED = ":: Proceed with installation? [Y/n] "
YES_NO_ENDS = ("[Y/n] ", "[y/N] ")
SELECT_END = re.compile(r"\(default=(?:[0-9]+|all)\): $")
IDLE_S = 120
HARD_S = 900
CHUNK = 65536


def refuse(why):
    sys.stderr.write(f"record-guarded: refused: {why}\n")
    sys.exit(2)


def check_place():
    if os.geteuid() != 0:
        refuse("not root")
    if os.uname().nodename != HOSTNAME:
        refuse(f"host name is not {HOSTNAME}")
    virt = subprocess.run(
        ["/usr/bin/systemd-detect-virt", "--vm"],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        env={"LC_ALL": "C", "PATH": "/usr/bin"},
    )
    if virt.returncode != 0:
        refuse("systemd-detect-virt --vm failed: not a virtual machine")
    return virt.stdout.decode().strip()


def is_prompt(line):
    return line.endswith(YES_NO_ENDS) or SELECT_END.search(line) is not None


def main():
    if len(sys.argv) != 4:
        refuse("usage: record-guarded.py SCENARIOS_JSON CASE OUT_DIR")
    virt = check_place()
    scenarios_path, case, out_dir = sys.argv[1:]
    with open(scenarios_path, "rb") as f:
        scenarios_bytes = f.read()
    scenario = json.loads(scenarios_bytes)[case]
    argv = scenario["argv"]
    if argv[0] != "/usr/bin/pacman":
        refuse("argv[0] is not /usr/bin/pacman")
    env = {"LC_ALL": "C", "PATH": "/usr/bin"}
    os.makedirs(out_dir, mode=0o700)
    with open(__file__, "rb") as f:
        self_sha = hashlib.sha256(f.read()).hexdigest()
    argv_sha = hashlib.sha256("\0".join(argv).encode()).hexdigest()
    start = {
        "case": case, "pid": os.getpid(), "uid": os.geteuid(), "virt": virt,
        "argv": argv, "argv_sha256": argv_sha, "env": env,
        "recorder_sha256": self_sha,
        "scenarios_sha256": hashlib.sha256(scenarios_bytes).hexdigest(),
        "utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    # The start line goes out before anything else.
    with open(os.path.join(out_dir, "start.json"), "w") as f:
        f.write(json.dumps(start) + "\n")

    events = open(os.path.join(out_dir, "events.jsonl"), "w")
    t0 = time.monotonic_ns()

    def ms():
        return round((time.monotonic_ns() - t0) / 1e6, 3)

    def log(record):
        events.write(json.dumps(record, ensure_ascii=False) + "\n")
        events.flush()

    def log_bytes(fd, data):
        record = {"t": ms(), "fd": fd}
        try:
            record["text"] = data.decode("utf-8")
        except UnicodeDecodeError:
            record["b64"] = base64.b64encode(data).decode()
        log(record)

    proc = subprocess.Popen(
        argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        env=env, cwd="/", umask=0o022, start_new_session=True, close_fds=True,
        restore_signals=True, bufsize=0,
    )
    out_fd, err_fd = proc.stdout.fileno(), proc.stderr.fileno()
    os.set_blocking(out_fd, False)
    os.set_blocking(err_fd, False)
    stdin_open = True
    summary = {"prompts": [], "replies": [], "unexpected": [], "watchdog": False,
               "hard_limit": False, "write_errors": []}
    expect = scenario.get("expect", [])
    replacements = list(scenario.get("replacements", []))
    line = b""            # the current stderr line, from its last newline
    prompt_from = 0       # where on it the text after its last prompt starts

    def close_stdin():
        nonlocal stdin_open
        if stdin_open:
            proc.stdin.close()
            stdin_open = False
            log({"t": ms(), "fd": "in-close"})

    def write(reply):
        data = reply.encode() + b"\n"
        assert data in (b"y\n", b"n\n")
        try:
            os.write(proc.stdin.fileno(), data)
        except OSError as why:
            summary["write_errors"].append(str(why))
        log({"t": ms(), "fd": "in", "text": data.decode()})
        summary["replies"].append(reply)

    def answer(prompt, same_line):
        at = len(summary["prompts"])
        summary["prompts"].append({"t": ms(), "prompt": prompt, "stdin_open": stdin_open,
                                   "same_line_as_previous": same_line})
        expected = at < len(expect) and re.fullmatch(expect[at], prompt) is not None
        if not expected:
            summary["unexpected"].append(prompt)
        if not stdin_open:
            return
        if same_line:
            # The guard answers one prompt per line: a second one while stdin
            # is open is a finding, refused here.
            summary["unexpected"].append("second prompt on an answered line: " + prompt)
            write("n")
            close_stdin()
            return
        if expected and prompt == PROCEED:
            write(scenario["proceed"])
            close_stdin()
        elif expected and prompt.startswith(":: Replace ") and prompt[3:-len("? [Y/n] ")] in replacements:
            replacements.remove(prompt[3:-len("? [Y/n] ")])
            write("y")
        else:
            write("n")
            close_stdin()

    def drain_stdout():
        got = False
        while True:
            try:
                data = os.read(out_fd, CHUNK)
            except BlockingIOError:
                return got, False
            if not data:
                return got, True
            log_bytes("out", data)
            got = True

    if scenario.get("stdin_closed"):
        close_stdin()

    open_fds = {out_fd: "out", err_fd: "err"}
    last_byte = time.monotonic()
    started = time.monotonic()
    interrupted = None
    while open_fds:
        ready, _, _ = select.select(list(open_fds), [], [], 1.0)
        now = time.monotonic()
        if not ready:
            if stdin_open and now - last_byte > IDLE_S:
                summary["watchdog"] = True
                log({"t": ms(), "watchdog": "idle stdin closed"})
                close_stdin()
            if now - started > HARD_S and interrupted is None:
                summary["hard_limit"] = True
                interrupted = now
                os.killpg(proc.pid, signal.SIGINT)
            if interrupted is not None and now - interrupted > 10:
                os.killpg(proc.pid, signal.SIGKILL)
            continue
        if err_fd in ready or out_fd in ready:
            # stdout first, always: what pacman flushed before a prompt is
            # in the pipe before the prompt is read.
            if out_fd in open_fds:
                got, eof = drain_stdout()
                last_byte = now if got else last_byte
                if eof:
                    del open_fds[out_fd]
            if err_fd in ready and err_fd in open_fds:
                try:
                    data = os.read(err_fd, CHUNK)
                except BlockingIOError:
                    data = None
                if data == b"":
                    del open_fds[err_fd]
                elif data:
                    log_bytes("err", data)
                    last_byte = now
                    for at, byte in enumerate(data):
                        if byte == 0x0A:
                            line = b""
                            prompt_from = 0
                            continue
                        line += bytes([byte])
                        text = line[prompt_from:].decode("utf-8", "replace")
                        if not is_prompt(text):
                            continue
                        same_line = prompt_from > 0
                        prompt_from = len(line)
                        if at + 1 < len(data) and stdin_open:
                            # pacman went past a prompt without reading:
                            # the guard would refuse it as unanswered.
                            summary["unexpected"].append("prompt passed mid-chunk: " + text)
                        answer(text, same_line)
    code = proc.wait()
    close_stdin()
    if code < 0:
        log({"t": ms(), "signal": -code})
    else:
        log({"t": ms(), "exit": code})
    events.close()
    summary["exit"] = code
    with open(os.path.join(out_dir, "summary.json"), "w") as f:
        f.write(json.dumps(summary, ensure_ascii=False, indent=1) + "\n")


if __name__ == "__main__":
    main()
