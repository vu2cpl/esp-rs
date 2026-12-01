# Speak to an OWRX over TLS the way the dial does: same request, frames in tiny records.
import socket, ssl, sys, os, time
host = sys.argv[1]; port = int(sys.argv[2]) if len(sys.argv) > 2 else 443
split = sys.argv[3] if len(sys.argv) > 3 else "pieces"
ctx = ssl.create_default_context(); ctx.check_hostname = False; ctx.verify_mode = ssl.CERT_NONE
ctx.minimum_version = ssl.TLSVersion.TLSv1_3
s = ctx.wrap_socket(socket.create_connection((host, port)), server_hostname=host)
print("tls", s.version(), s.cipher())
s.sendall(f"GET /ws/ HTTP/1.1\r\nHost: {host}\r\nUser-Agent: VU2CPL-Knob-Dial/0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: a25vYi1kaWFsLW93cngxMg==\r\nSec-WebSocket-Version: 13\r\n\r\n".encode())
head = b""
while not head.endswith(b"\r\n\r\n"):
    head += s.recv(1)
print(head.split(b"\r\n")[0])
def ws(data):
    m = os.urandom(4); n = len(data)
    h = bytes([0x81, 0x80 | n]) if n < 126 else bytes([0x81, 0xfe]) + n.to_bytes(2, "big")
    body = bytes(b ^ m[i % 4] for i, b in enumerate(data))
    if split == "pieces":
        s.sendall(h + m)
        for k in range(0, n, 32): s.sendall(body[k:k+32])
    else:
        s.sendall(h + m + body)
ws(b"SERVER DE CLIENT client=openwebrx.js type=receiver")
ws(b'{"type":"connectionproperties","params":{"output_rate":12000,"hd_output_rate":12000}}')
ws(b'{"type":"dspcontrol","action":"start"}')
t = time.time(); tot = 0
try:
    while time.time() - t < 8:
        d = s.recv(16384)
        if not d: print("closed"); break
        tot += len(d)
except Exception as e: print("err", e)
print("got", tot, "B in", round(time.time() - t, 1), "s")
