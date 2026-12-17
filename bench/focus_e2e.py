# Manual end-to-end check of focus protection on macOS (needs a quiet machine and shows on screen).
#
#   python3 bench/focus_e2e.py                      # restore on (the default for the daemon)
#   python3 bench/focus_e2e.py --no-restore-focus   # detection only
#
# It waits until you have not touched the keyboard or mouse for 4 s (the guard correctly does nothing if
# you have), starts a daemon, presses a Finder menu item, and 300 ms after the press returns has Finder
# pull itself to the front, which is what an app that steals focus late looks like. It then prints who
# was in front over time, the note the next result carries, and the focus metrics.
import subprocess, time, threading, re, os, ctypes, sys
D="./target/release/deskhand"; sock="/tmp/dh-focus-e2e.sock"; audit="/tmp/dh-focus-e2e.audit"
extra=sys.argv[1:]   # e.g. --no-restore-focus
for f in (sock,audit):
    try: os.remove(f)
    except FileNotFoundError: pass
cg=ctypes.CDLL('/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics')
cg.CGEventSourceSecondsSinceLastEventType.restype=ctypes.c_double
cg.CGEventSourceSecondsSinceLastEventType.argtypes=[ctypes.c_int32, ctypes.c_uint32]
idle=lambda: cg.CGEventSourceSecondsSinceLastEventType(1,0xFFFFFFFF)
def front(): return subprocess.run(["lsappinfo","front"],capture_output=True,text=True).stdout.strip()
def name(asn):
    o=subprocess.run(["lsappinfo","info","-only","name",asn],capture_output=True,text=True).stdout
    m=re.search(r'"([^"]+)"',o); return m.group(1) if m else asn
daemon=subprocess.Popen([D,"daemon","--socket",sock,"--audit",audit,"--allow","Finder"]+extra,stderr=subprocess.PIPE); time.sleep(1.2)
tree=subprocess.run([D,"tree","Finder","--full","--socket",sock],capture_output=True,text=True).stdout
item=re.search(r'\[([0-9.]+)\] AXMenuItem "Bring All to Front"',tree).group(1)
t_wait=time.time()
while idle()<4.0 and time.time()-t_wait<90: time.sleep(0.5)
print(f"[{' '.join(extra) or 'default'}] waited {time.time()-t_wait:.0f}s; user idle {idle():.1f}s")
if idle()<4.0: print("machine never went quiet"); daemon.terminate(); raise SystemExit
f0=front(); print("front before:", name(f0))
samples=[]; stop=False
def poll():
    t0=time.perf_counter()
    while not stop: samples.append(((time.perf_counter()-t0)*1000, front())); time.sleep(0.01)
th=threading.Thread(target=poll); th.start(); time.sleep(0.2)
subprocess.Popen(["osascript","-e","delay 0.3","-e",'tell application "Finder" to activate'])
r=subprocess.run([D,"press","Finder",item,"--socket",sock],capture_output=True,text=True); t_ret=samples[-1][0]
time.sleep(2.0); stop=True; th.join()
prev=None; print("timeline (ms since the press returned):")
for t,f in samples:
    if f!=prev: print(f"  {t-t_ret:7.0f}  {name(f)}"); prev=f
print("front at the end:", name(front()), "| back to the original:", front()==f0)
r2=subprocess.run([D,"press","Finder",item,"--socket",sock,"--metrics"],capture_output=True,text=True)
print("next result:", r2.stdout.strip().splitlines()[0][:300])
mm=re.search(r'"focus_steals":(\d+),"late_focus_steals":(\d+),"focus_restored":(\d+),"focus_restore_failures":(\d+)',r2.stderr)
print("metrics steals/late/restored/failures =", mm.groups() if mm else r2.stderr[-200:])
daemon.terminate()
