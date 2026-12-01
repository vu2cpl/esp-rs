"""Open an UberSDR session + /ws/user-spectrum (binary8 v2) and report frames."""
import asyncio, json, struct, time, uuid, urllib.request, gzip
import websockets
HOST = __import__("os").environ.get("UBERSDR", "192.168.1.10:8080")
async def main():
    sid = str(uuid.uuid4())
    req = urllib.request.Request(f"http://{HOST}/connection", data=json.dumps({"user_session_id": sid}).encode(),
                                 headers={"Content-Type": "application/json", "User-Agent": "VU2CPL-test/0.1"})
    print("POST /connection:", urllib.request.urlopen(req, timeout=10).read()[:200])
    print("desc:", urllib.request.urlopen(urllib.request.Request(f"http://{HOST}/api/description", headers={"User-Agent":"VU2CPL-test/0.1"}), timeout=10).read()[:0] or "")
    d = json.loads(urllib.request.urlopen(urllib.request.Request(f"http://{HOST}/api/description", headers={"User-Agent":"VU2CPL-test/0.1"}), timeout=10).read())
    print("tuning_range:", d.get("tuning_range"))
    url = f"ws://{HOST}/ws/user-spectrum?user_session_id={sid}&mode=binary8&version=2"
    async with websockets.connect(url, max_size=None, user_agent_header="VU2CPL-test/0.1") as ws:
        t0 = time.time(); n = 0; sizes = {}; zoomed = False
        while time.time() - t0 < 8:
            m = await ws.recv()
            if isinstance(m, str):
                print("text:", m[:300]); continue
            if m[:2] == b"\x1f\x8b":
                j = gzip.decompress(m); print("gzip json:", j[:300]); 
                if not zoomed:
                    cfg = json.loads(j)
                    if cfg.get("type") == "config":
                        bc = cfg["binCount"]; await ws.send(json.dumps({"type":"zoom","frequency":7100000,"binBandwidth":200000/bc})); zoomed=True; print("zoom sent, bins", bc)
                continue
            n += 1; fl = m[5]; sizes[fl] = sizes.get(fl, 0) + 1
            if n <= 4 or n % 40 == 0:
                cen = struct.unpack_from("<Q", m, 16)[0]
                print(f"bin {len(m)} B magic {m[:4]} ver {m[4]} flags {fl:#x} center {cen} hdr {m[:24].hex()}")
        dt = time.time() - t0
        print(f"{n} frames in {dt:.1f}s = {n/dt:.1f}/s, flags {sizes}")
asyncio.run(main())
