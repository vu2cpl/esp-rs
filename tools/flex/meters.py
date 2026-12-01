"""Read-only: the radio's TX meter list and a few seconds of meter packets.

Prints the meter status lines' length, the TX meters (FWDPWR, REFPWR, SWR)
with their ids and units, then listens on a UDP port given with
`client udpport` and decodes the meter packets (class 0x8002: 28-byte
VITA header, then u16 id / i16 value pairs, big-endian). Not a GUI client;
keys nothing; leaves nothing on the radio. FLEX_IP must be set.
"""
import os, socket, select, time, re, struct
ip = os.environ['FLEX_IP']
u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); u.bind(('', 0)); port = u.getsockname()[1]
t = socket.create_connection((ip, 4992), timeout=5); t.setblocking(False)
buf = b''; lines = []
def pump(s):
    global buf
    end = time.time() + s
    while time.time() < end:
        r, _, _ = select.select([t], [], [], 0.1)
        if r:
            buf += t.recv(65536)
            while b'\n' in buf:
                l, buf = buf.split(b'\n', 1); lines.append(l.decode('latin1').strip())
pump(1)
t.send(f'C1|client udpport {port}\nC2|sub meter all\n'.encode())
pump(2)
ml = [l for l in lines if '|meter ' in l]
print(f'{len(ml)} meter status lines, longest {max((len(l) for l in ml), default=0)} chars, '
      f'{sum(l.count(".nam=") for l in ml)} meters')
ids = {}
for l in ml:
    body = l.split('|', 1)[1][6:]
    d = {}
    for tok in body.split('#'):
        m = re.match(r'(\d+)\.(\w+)=(.*)', tok)
        if m: d.setdefault(int(m[1]), {})[m[2]] = m[3]
    for i, v in d.items():
        if v.get('src', '').startswith('TX') or v.get('nam') in ('FWDPWR', 'REFPWR', 'SWR'):
            ids[i] = v
            print(f"  id {i}: src={v.get('src')} nam={v.get('nam')} unit={v.get('unit')} low={v.get('low')} hi={v.get('hi')} fps={v.get('fps')}")
print([l[:120] for l in lines if l.startswith('R')])
n = 0; seen = {}
end = time.time() + 3
while time.time() < end:
    r, _, _ = select.select([u], [], [], 0.2)
    if not r: continue
    p, _ = u.recvfrom(65536)
    if len(p) < 28 or struct.unpack('>H', p[14:16])[0] != 0x8002: continue
    n += 1
    for k in range(28, len(p) - 3, 4):
        i, v = struct.unpack('>Hh', p[k:k + 4])
        if i in ids: seen[i] = v
print(f'{n} meter packets in 3 s; TX meters now:', {ids[i]["nam"]: v / 128 for i, v in seen.items()})
t.close()
