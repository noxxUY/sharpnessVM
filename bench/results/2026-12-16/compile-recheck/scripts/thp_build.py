"""Fresh SharpnessVM session: compile Lua with guest transparent huge pages on, then off."""
import sys, re
sys.path.insert(0, r"C:\Users\noxx\Desktop\sharpnessd\bench\scripts")
import run_bench as rb
from consoles import SharpnessConsole
c = SharpnessConsole(rb.SHARP_EXE, [rb.MASTER, rb.DATA_SHARP])
try:
    c.login(180)
    c.run("ip link set eth0 up; udhcpc -i eth0 -q -n 2>&1 | tail -1", 30)
    c.run(f"printf '{rb.REPOS}' > /etc/apk/repositories", 10)
    c.run("apk add build-base >/dev/null 2>&1", 300)
    c.run(f"cd /tmp && wget -q {rb.LUA_URL} && tar xzf lua-5.4.7.tar.gz", 120, check=True)
    print(c.run("cat /sys/kernel/mm/transparent_hugepage/enabled", 10).strip())
    B = "cd /tmp/lua-5.4.7 && time sh -c 'for i in 1 2 3 4 5; do make clean >/dev/null 2>&1; make -j4 linux >/dev/null 2>&1; done'"
    for mode in ("always", "never", "always", "never"):
        c.run(f"echo {mode} > /sys/kernel/mm/transparent_hugepage/enabled", 10)
        c.run(B, 300)  # warm-up
        for i in range(2):
            o = c.run(B, 300)
            print(mode, " ".join(l.strip() for l in o.splitlines() if re.match(r"\s*(real|user|sys)", l)), flush=True)
finally:
    c.close()
