"""Serial-console drivers for the benchmark: SharpnessVM (stdio pipes) and VirtualBox (UART1 as a TCP server).

Both expose the same `Console` API, so the very same benchmark script drives either product.
"""
import re, socket, subprocess, threading, time, uuid

VBOXMANAGE = r"C:\Program Files\Oracle\VirtualBox\VBoxManage.exe"


class Console:
    def __init__(self):
        self.buf = bytearray()
        self.lock = threading.Lock()
        self.closed = False
        self.login_time = None   # perf_counter() at the moment "login: " first arrived
        self.last_byte = time.time()
        self.last_hb = None      # time of the last guest heartbeat byte (None until the heartbeat runs)
        self.kicks = []          # times at which the watchdog had to pause/resume a frozen VirtualBox guest
        self.stalls = []         # times at which a command hung with the guest alive and had to be interrupted

    # -- implemented by subclasses -------------------------------------------------
    def _send(self, data: bytes): raise NotImplementedError

    # -- shared --------------------------------------------------------------------
    def _feed(self, data: bytes):
        self.last_byte = time.time()
        if b"\x01" in data:      # heartbeat bytes are not console text
            self.last_hb = time.time()
            data = data.replace(b"\x01", b"")
            if not data:
                return
        with self.lock:
            self.buf.extend(data)
            if self.login_time is None and b"login: " in self.buf:
                self.login_time = time.perf_counter()

    def text(self) -> str:
        with self.lock:
            return self.buf.decode("utf-8", errors="replace")

    def send(self, s: str):
        self._send(s.encode())

    def expect(self, pattern: str, timeout: float, start: int = 0):
        """Wait until regex `pattern` matches the console text after offset `start`; returns (match, end_offset)."""
        rx = re.compile(pattern)
        end = time.time() + timeout
        while time.time() < end:
            t = self.text()
            m = rx.search(t, start)
            if m:
                return m, m.end()
            time.sleep(0.02)
        raise TimeoutError(f"timeout waiting for {pattern!r}; tail: {self.text()[-400:]!r}")

    def login(self, timeout=120):
        self.expect(r"login: $|login: ?\r?\n?$", timeout) if False else self.expect(r"login: ", timeout)
        self.send("root\n")
        self.expect(r"# ("+chr(27)+r"\[6n)?$", 30)
        # quiet the tty: no echo clutter, no kernel messages, wide window
        self.run("stty -echo; dmesg -n 1; export PS1='# '; stty cols 200", 10)
        # one heartbeat byte per second on the console: lets the host see a frozen guest (see VBoxConsole)
        self.send("(while :; do printf '\\001' > /dev/ttyS0; sleep 1; done) > /dev/null 2>&1 &" + chr(10))
        self.expect(r"# $", 5)
        time.sleep(1.5)

    def run(self, cmd: str, timeout: float = 120, check=False) -> str:
        """Like _run, but repeats the command if the watchdog had to unfreeze the guest while it ran
        (a run disturbed by a freeze is not a valid measurement)."""
        for attempt in range(6):
            k0 = len(self.kicks)
            out = None
            try:
                out = self._run(cmd, timeout + (60 if attempt else 0), check)
            except TimeoutError:
                if len(self.kicks) == k0:
                    # the guest is alive (heartbeat) but the command never finished: seen on VirtualBox, where a
                    # command sometimes hangs forever. Interrupt it and repeat; the run is not used as a measurement.
                    self.stalls.append(time.time())
                    print(f"  [stall] {cmd[:50]!r} did not finish in time; Ctrl+C and repeat (attempt {attempt + 2})", flush=True)
                    self.send("\x03\n")
                    time.sleep(3)
                    continue
            if out is not None and len(self.kicks) == k0:
                return out
            print(f"  [watchdog] guest froze during {cmd[:50]!r}; repeating (attempt {attempt + 2})", flush=True)
            time.sleep(3)
        raise RuntimeError("guest keeps freezing")

    def _run(self, cmd: str, timeout: float = 120, check=False) -> str:
        """Run a shell command, return its output (echo off) — exit status in `self.last_rc`."""
        tag = "S" + uuid.uuid4().hex[:8]
        start = len(self.text())
        # the closing tag is built from two quoted halves so the tty echo of the command line cannot match it
        self.send(f"{cmd}\necho {tag[:5]}''{tag[5:]}:$?\n")
        m, end = self.expect(re.escape(tag) + r":(\d+)\r?\n", timeout, start)
        self.last_rc = int(m.group(1))
        out = self.text()[start:m.start()]
        out = out.replace("\r", "")
        if check and self.last_rc != 0:
            raise RuntimeError(f"{cmd!r} failed rc={self.last_rc}: {out[-500:]}")
        return out


class SharpnessConsole(Console):
    def __init__(self, exe, disks, mem="1G", cpus=4, extra=()):
        super().__init__()
        args = [exe, "run", "--mem", mem, "--cpus", str(cpus)]
        for d in disks:
            args += ["--disk", d]
        args += ["--boot-timeout", "0", "--no-display", *extra]
        self.t0 = time.perf_counter()
        self.p = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        threading.Thread(target=self._reader, daemon=True).start()

    def _reader(self):
        while True:
            b = self.p.stdout.read1(65536)
            if not b:
                break
            self._feed(b)
        self.closed = True

    def _send(self, data):
        self.p.stdin.write(data)
        self.p.stdin.flush()

    def close(self):
        if self.p.poll() is None:
            self.p.kill()
        self.p.wait()


class VBoxConsole(Console):
    def __init__(self, name, port):
        super().__init__()
        self.name, self.port = name, port
        self.t0 = time.perf_counter()
        self.t0_wall = time.time()
        self.start = subprocess.Popen([VBOXMANAGE, "startvm", name, "--type", "headless"],
                                      stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        self.sock = None
        deadline = time.time() + 60
        while time.time() < deadline:
            try:
                self.sock = socket.create_connection(("127.0.0.1", port), timeout=1)
                break
            except OSError:
                time.sleep(0.01)
        if self.sock is None:
            raise RuntimeError("could not connect to the VBox serial port: " + self.start.communicate()[0].decode(errors="replace"))
        self.sock.settimeout(None)
        threading.Thread(target=self._reader, daemon=True).start()
        threading.Thread(target=self._watchdog, daemon=True).start()

    def _reader(self):
        while True:
            try:
                b = self.sock.recv(65536)
            except OSError:
                break
            if not b:
                break
            self._feed(b)
        self.closed = True

    def _watchdog(self):
        """VirtualBox on WHP ("NEM") sometimes freezes the whole guest (all vCPUs idle, no timer ever fires again;
        0% host CPU). `controlvm pause` + `resume` revives it. After login the guest prints a heartbeat byte every
        second; before login we look for console silence. Every intervention is recorded in `self.kicks`."""
        while not self.closed and self.sock is not None:
            time.sleep(1)
            now = time.time()
            frozen = (self.last_hb is not None and now - self.last_hb > 5) or                      (self.last_hb is None and now - self.last_byte > 12)
            if frozen and self._host_cpu_cores() > 0.3:
                # busy, not frozen: with all 4 vCPUs saturated the guest's heartbeat shell can starve for a long time
                self.starved_s = getattr(self, "starved_s", 0) + 1
                frozen = False
                time.sleep(4)  # do not poll PowerShell more often than that while the guest is saturated
            if frozen:
                self.kicks.append(now)
                print(f"  [watchdog] VirtualBox guest frozen at +{now - self.t0_wall:.0f}s: pause/resume", flush=True)
                subprocess.run([VBOXMANAGE, "controlvm", self.name, "pause"], capture_output=True)
                time.sleep(0.5)
                subprocess.run([VBOXMANAGE, "controlvm", self.name, "resume"], capture_output=True)
                self.last_hb = now if self.last_hb is not None else None
                self.last_byte = now

    def _host_cpu_cores(self):
        """CPU used by the VM's VBoxHeadless process over ~0.7 s, in cores (0 = the guest is idle/frozen)."""
        ps = ("$a=(Get-Process VBoxHeadless|measure CPU -sum).Sum; Start-Sleep -m 700; "
              "((Get-Process VBoxHeadless|measure CPU -sum).Sum-$a)/0.7")
        try:
            return float(subprocess.run(["powershell", "-NoProfile", "-c", ps], capture_output=True, text=True, timeout=20).stdout.strip() or 0)
        except (ValueError, subprocess.TimeoutExpired):
            return 0.0

    def _send(self, data):
        # VirtualBox's emulated UART sometimes drops bytes of a burst while the guest is busy; pace the input
        for i in range(0, len(data), 4):
            self.sock.sendall(data[i:i + 4])
            time.sleep(0.003)

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass
        subprocess.run([VBOXMANAGE, "controlvm", self.name, "poweroff"], capture_output=True)
        # wait until the VM is really gone before the next run
        for _ in range(100):
            r = subprocess.run([VBOXMANAGE, "showvminfo", self.name, "--machinereadable"], capture_output=True, text=True)
            if 'VMState="poweroff"' in r.stdout:
                break
            time.sleep(0.2)
