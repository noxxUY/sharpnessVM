"""Boot SharpnessVM with SHARPNESSVM_STATS, compile Lua once (warm) + 2 measured, power off, print the exit stats."""
import os, sys, time, re
sys.path.insert(0, r"C:\Users\noxx\Desktop\sharpnessd\bench\scripts")
import run_bench as rb
from consoles import SharpnessConsole
os.environ["SHARPNESSVM_STATS"] = "1"
extra = sys.argv[1:]
c = SharpnessConsole(rb.SHARP_EXE, [rb.MASTER, rb.DATA_SHARP])
c.login(180)
c.run("ip link set eth0 up; udhcpc -i eth0 -q -n 2>&1 | tail -1", 30)
c.run(f"printf '{rb.REPOS}' > /etc/apk/repositories", 10)
c.run("apk add build-base >/dev/null 2>&1", 300)
c.run(f"cd /tmp && wget -q {rb.LUA_URL} && tar xzf lua-5.4.7.tar.gz", 120, check=True)
print(c.run("cat /sys/devices/system/clocksource/clocksource0/current_clocksource; dmesg | grep -iE 'hypervisor|kvm|apic|tsc' | head -20", 20))
for i in range(3):
    o = c.run("cd /tmp/lua-5.4.7 && time sh -c 'for i in 1 2 3 4 5; do make clean >/dev/null 2>&1; make -j4 linux >/dev/null 2>&1; done'", 300)
    print("build", i, " ".join(l.strip() for l in o.splitlines() if re.match(r"\s*(real|user|sys)", l)), flush=True)
print(c.run("cat /proc/interrupts | head -30; vmstat 1 2 | tail -1", 20))
c.send("poweroff -f\n")
time.sleep(3)
t = c.text()
print("\n".join(l for l in t.splitlines() if "[stats]" in l))
c.close()
