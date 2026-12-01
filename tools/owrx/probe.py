"""Mac-side probe of an OpenWebRX / OpenWebRX+ receiver: what the knob dial's
Receiver mode will speak (handshake, config, FFT lines, audio, S-meter).

Never sends `selectprofile`: that retunes the SDR for every listener.

Usage (needs the `websockets` package, e.g. in a scratch venv):
    python probe.py http://<ubersdr-host>:8874/ [seconds] [dial_hz] [mode]
"""

import asyncio, json, struct, sys, time, urllib.parse

import websockets

# IMA ADPCM, as openwebrx.js's ImaAdpcmCodec.
STEP = [7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80,
        88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598,
        658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327,
        3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289,
        16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767]
IDX = [-1, -1, -1, -1, 2, 4, 6, 8]


class Ima:
    def __init__(self):
        self.reset()

    def reset(self):
        self.index, self.prev = 0, 0

    def nib(self, n):
        step = STEP[self.index]
        diff = step >> 3
        if n & 1: diff += step >> 2
        if n & 2: diff += step >> 1
        if n & 4: diff += step
        if n & 8: diff = -diff
        self.prev = max(-32768, min(32767, self.prev + diff))
        self.index = max(0, min(88, self.index + IDX[n & 7]))
        return self.prev

    def decode(self, data):
        out = []
        for b in data:
            out.append(self.nib(b & 0x0f))
            out.append(self.nib(b >> 4))
        return out


async def main():
    url = sys.argv[1]
    secs = float(sys.argv[2]) if len(sys.argv) > 2 else 15
    want_hz = int(sys.argv[3]) if len(sys.argv) > 3 else None
    mode = sys.argv[4] if len(sys.argv) > 4 else "usb"
    u = urllib.parse.urlparse(url)
    ws_url = ("wss" if u.scheme == "https" else "ws") + "://" + u.netloc + u.path.rstrip("/") + "/ws/"
    print("connecting", ws_url)
    cfg = {}
    fft_n = audio_n = audio_bytes = 0
    t0 = time.time()
    tuned = False
    async with websockets.connect(ws_url, max_size=None, user_agent_header="VU2CPL-Knob-Dial/0.1") as ws:
        await ws.send("SERVER DE CLIENT client=openwebrx.js type=receiver")
        await ws.send(json.dumps({"type": "connectionproperties", "params": {"output_rate": 12000, "hd_output_rate": 48000}}))
        await ws.send(json.dumps({"type": "dspcontrol", "action": "start"}))
        fftc = Ima()
        while time.time() - t0 < secs:
            try:
                m = await asyncio.wait_for(ws.recv(), 2)
            except asyncio.TimeoutError:
                continue
            if isinstance(m, str):
                if m.startswith("CLIENT DE SERVER"):
                    print("handshake:", m)
                    continue
                v = json.loads(m)
                t = v.get("type")
                val = v.get("value")
                if t == "config":
                    keys = {k: val[k] for k in val if k in ("center_freq", "samp_rate", "fft_size", "fft_fps", "fft_compression",
                                                            "audio_compression", "waterfall_levels", "waterfall_auto_levels",
                                                            "start_freq", "start_mod", "profile_id", "sdr_id", "allow_center_freq_changes",
                                                            "initial_squelch_level", "tuning_step", "max_clients")}
                    print("config:", json.dumps(keys))
                    cfg.update(val)
                    if not tuned and "center_freq" in cfg and "samp_rate" in cfg:
                        c, r = cfg["center_freq"], cfg["samp_rate"]
                        hz = want_hz if want_hz and abs(want_hz - c) < r * 0.45 else int(cfg.get("start_freq", c))
                        lo, hi = {"usb": (300, 2700), "lsb": (-2700, -300), "am": (-4000, 4000), "nfm": (-6000, 6000)}.get(mode, (300, 2700))
                        await ws.send(json.dumps({"type": "dspcontrol", "params": {"mod": mode, "offset_freq": hz - c,
                                                  "low_cut": lo, "high_cut": hi, "squelch_level": -150}}))
                        print(f"tuned {hz} Hz {mode} (offset {hz - c})")
                        tuned = True
                elif t == "smeter":
                    if int((time.time() - t0) * 4) % 8 == 0:
                        print("smeter:", val)
                elif t in ("profiles", "sdr_profiles"):
                    print(t + ":", json.dumps(val)[:400])
                elif t in ("receiver_details", "features", "modes", "bookmarks", "dial_frequencies", "backoff", "sdr_error",
                           "demodulator_error", "clients", "cpuusage", "temperature", "battery", "secondary_config"):
                    s = json.dumps(val)
                    print(t + ":", s[:300] + ("..." if len(s) > 300 else ""))
                else:
                    print("text", t)
            else:
                kind = m[0]
                if kind == 1:
                    fft_n += 1
                    if fft_n <= 2 or fft_n % 50 == 0:
                        body = m[1:]
                        if cfg.get("fft_compression") == "adpcm":
                            fftc.reset()
                            vals = [x / 100 for x in fftc.decode(body)[10:]]
                        else:
                            vals = list(struct.unpack(f"<{len(body)//4}f", body[: len(body) // 4 * 4]))
                        print(f"fft #{fft_n}: {len(m)} B -> {len(vals)} bins, min {min(vals):.1f} max {max(vals):.1f} dB")
                elif kind == 2:
                    audio_n += 1
                    audio_bytes += len(m) - 1
                elif kind in (3, 4):
                    pass
        el = time.time() - t0
        comp = cfg.get("audio_compression")
        samples = audio_bytes * 2 if comp == "adpcm" else audio_bytes // 2
        print(f"in {el:.1f} s: {fft_n} fft lines ({fft_n/el:.1f}/s), {audio_n} audio frames, {audio_bytes} B "
              f"({audio_bytes/el/1000:.1f} kB/s), {comp}: ~{samples/el:.0f} samples/s")


asyncio.run(main())
