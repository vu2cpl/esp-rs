# Pull UberSDR audio like the dial does and report rate and gaps.
import asyncio, json, time, uuid, urllib.request, sys, websockets
base = sys.argv[1].rstrip("/"); secs = float(sys.argv[2]) if len(sys.argv) > 2 else 20
UA = "VU2CPL-test/0.1"
async def main():
    sid = str(uuid.uuid4())
    r = urllib.request.Request(base + "/connection", data=json.dumps({"user_session_id": sid}).encode(),
                               headers={"Content-Type": "application/json", "User-Agent": UA})
    print("connection:", urllib.request.urlopen(r, timeout=10).read()[:120])
    ws = base.replace("https://", "wss://").replace("http://", "ws://")
    url = f"{ws}/ws?frequency=7100000&mode=lsb&bandwidthLow=-2700&bandwidthHigh=-300&user_session_id={sid}&format=pcm-zstd&version=3"
    async with websockets.connect(url, max_size=None, user_agent_header=UA) as w:
        t0 = last = time.time(); tot = n = 0; gap = 0; win = t0
        while time.time() - t0 < secs:
            m = await w.recv(); now = time.time()
            if isinstance(m, bytes):
                tot += len(m); n += 1; gap = max(gap, now - last); last = now
            if now - win >= 5:
                print(f"{n} msgs, {tot/(now-win)/1000:.1f} kB/s, longest gap {gap*1000:.0f} ms"); tot = n = 0; gap = 0; win = now
asyncio.run(main())
