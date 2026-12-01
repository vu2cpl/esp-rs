#!/usr/bin/env python3
"""SmartLink probe for the Knob Dial (Mac only, stdlib only).

Answers: can the dial reach the 6600 over SmartLink with what it already
has (embedded-tls: TLS 1.3 only, AES-128-GCM)? It walks the whole chain
the dial would walk and reports what each step used:

  1. Auth0 (frtest.auth0.com): refresh token -> short-lived id token.
  2. smartlink.flexradio.com:443: register, radio list, `application connect`.
  3. The radio's public TLS port: TLS version, cipher, certificate key type;
     `wan validate`, then `ping` to show the command channel answers.

The radio's TLS port refuses any client the SmartLink server has not just
announced, so each TLS attempt gets its own `application connect`. It tries
TLS 1.3 only first (what the dial can do), then TLS 1.2, and says which works.

It never transmits, never registers as a GUI client (no slice, no
panadapter), and closes after `ping`. It sends nothing over UDP.

Sign-in: reuses rx-hub's refresh token (~/projects/rx-hub/smartlink.token,
from `rx-hub smartlink-login`). If Auth0 hands back a new refresh token,
it is written back to that file (mode 600) so rx-hub keeps working.
Tokens are never printed.

Usage:  python3 tools/flex/smartlink_probe.py [radio name or serial]
        (default: 6600)   --token FILE to use another token file
        --run PROG [--secs N] [--close-server]: get one handle and run
        `PROG ip port wan handle N` (tools/tls12test) instead of the TLS tests;
        --close-server drops the SmartLink server session first.
        TLS12_MODE=gui|state (environment) picks tls12test's mode instead of
        `wan`: `gui` sends the dial's Flex TRX opening as a GUI client with a
        test id; `state` only lists clients and slices.
"""
import json, os, socket, ssl, sys, time, urllib.request, urllib.error

AUTH0 = "https://frtest.auth0.com/oauth/token"
CLIENT_ID = "4Y9fEIIsVYyQo5u6jr7yBWc4lV5ugC2m"  # SmartSDR's public Auth0 app id
SERVER = ("smartlink.flexradio.com", 443)
TOKEN_FILE = os.path.expanduser("~/projects/rx-hub/smartlink.token")


def kv(s):
    out = {}
    for w in s.split():
        if "=" in w:
            k, v = w.split("=", 1)
            out[k] = v
    return out


def id_token(path):
    try:
        refresh = open(path).read().strip()
    except OSError:
        sys.exit(f"no token file {path}: run `rx-hub smartlink-login` first")
    body = json.dumps({"grant_type": "refresh_token", "refresh_token": refresh,
                       "client_id": CLIENT_ID}).encode()
    req = urllib.request.Request(AUTH0, body, {"Content-Type": "application/json",
                                               "User-Agent": "smartlink-probe"})
    t = time.time()
    try:
        v = json.load(urllib.request.urlopen(req, timeout=20))
    except urllib.error.HTTPError as e:
        why = json.load(e).get("error_description", e.reason)
        sys.exit(f"1. Auth0 refused the refresh token: {why} (run `rx-hub smartlink-login`)")
    new = v.get("refresh_token")
    if new and new != refresh:
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.write(fd, new.encode()); os.close(fd); os.chmod(path, 0o600)
        print("   (Auth0 rotated the refresh token; written back for rx-hub)")
    print(f"1. Auth0: id token OK in {int((time.time()-t)*1000)} ms")
    return v["id_token"]


class Server:
    """A registered session with the SmartLink server."""

    def __init__(self, token):
        raw = socket.create_connection(SERVER, timeout=10)
        self.s = ssl.create_default_context().wrap_socket(raw, server_hostname=SERVER[0])
        self.buf = b""
        print(f"2. SmartLink server: {self.s.version()} {self.s.cipher()[0]}")
        self.send(f"application register name=KnobDialProbe platform=macOS token={token}")

    def send(self, line):
        self.s.sendall(line.encode() + b"\n")

    def line(self, within):
        self.s.settimeout(within)
        while b"\n" not in self.buf:
            d = self.s.recv(65536)
            if not d:
                raise ConnectionError("SmartLink server closed the connection")
            self.buf += d
        l, self.buf = self.buf.split(b"\n", 1)
        return l.decode("latin1").strip()

    def radios(self):
        end = time.time() + 12
        while time.time() < end:
            l = self.line(max(0.1, end - time.time()))
            if l.startswith("application registration_invalid"):
                sys.exit("2. SmartLink refused the registration (token?)")
            if l.startswith("application info"):
                print(f"   our public IP as the server sees it: {kv(l).get('public_ip')}")
            if l.startswith("radio list"):
                return [kv(p) for p in l[len("radio list"):].split("|") if "serial=" in p]
        sys.exit("2. no radio list from the SmartLink server")

    def connect(self, serial, punch_port):
        self.send(f"application connect serial={serial} hole_punch_port={punch_port}")
        end = time.time() + 15
        while time.time() < end:
            l = self.line(max(0.1, end - time.time()))
            if l.startswith("radio connect_ready") and kv(l).get("serial", serial) == serial:
                return kv(l)["handle"]
        raise TimeoutError("no connect_ready from the radio within 15 s")


def ports(r):
    if r.get("public_tls_port", "-1") not in ("-1", "0", ""):
        return int(r["public_tls_port"]), int(r["public_udp_port"]), "manual forward"
    if r.get("upnp_supported") == "1":
        return int(r["public_upnp_tls_port"]), int(r["public_upnp_udp_port"]), "UPnP"
    return None


def try_radio(srv, r, tls13_only, ciphers="ALL:@SECLEVEL=0"):
    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); udp.bind(("", 0))
    handle = srv.connect(r["serial"], udp.getsockname()[1])
    tls_port, udp_port, how = ports(r)
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.check_hostname = False; ctx.verify_mode = ssl.CERT_NONE  # as FlexLib does
    if tls13_only:
        ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    else:
        ctx.minimum_version = ssl.TLSVersion.TLSv1_2
        ctx.maximum_version = ssl.TLSVersion.TLSv1_2
        ctx.set_ciphers(ciphers)  # ALL: don't refuse an old radio cipher ourselves
    label = "TLS 1.3 only" if tls13_only else f"TLS 1.2 ({'any cipher' if ciphers.startswith('ALL') else ciphers})"
    t = time.time()
    raw = socket.create_connection((r["public_ip"], tls_port), timeout=10)
    try:
        s = ctx.wrap_socket(raw)
    except (ssl.SSLError, OSError) as e:
        raw.close(); udp.close()
        print(f"3. radio {r['public_ip']}:{tls_port} ({how}), {label}: refused ({e.__class__.__name__}: {e})")
        return False
    ms = int((time.time() - t) * 1000)
    cert = s.getpeercert(binary_form=True) or b""
    keytype = "RSA" if b"\x2a\x86\x48\x86\xf7\x0d\x01\x01\x01" in cert else \
              "EC" if b"\x2a\x86\x48\xce\x3d\x02\x01" in cert else "unknown"
    print(f"3. radio {r['public_ip']}:{tls_port} ({how}), {label}: {s.version()} "
          f"{s.cipher()[0]}, cert key {keytype}, handshake {ms} ms; UDP port {udp_port}")
    s.settimeout(2)
    # Numbered, as FlexLib sends it: bare, the radio refuses every command
    # after it with 0x50000021.
    s.sendall(f"C0|wan validate handle={handle}\n".encode())
    buf, seen, end, asked = b"", [], time.time() + 10, False
    while time.time() < end:
        try:
            d = s.recv(65536)
        except socket.timeout:
            continue
        if not d:
            break
        buf += d
        while b"\n" in buf:
            l, buf = buf.split(b"\n", 1); seen.append(l.decode("latin1").strip())
            if seen[-1].startswith("H") and not asked:  # validated: our handle arrived
                s.sendall(b"C1|ping\n"); asked = True
        if any(l.startswith("R1|") for l in seen):
            break
    for l in seen:
        if l.startswith("V"):
            print(f"   radio protocol version {l[1:]}")
        elif l.startswith("H"):
            print(f"   `wan validate` accepted, client handle {l[1:]}")
        elif "|radio " in l and "callsign=" in l:
            m = kv(l.split("|", 1)[1])
            print(f"   radio status: nickname={m.get('nickname')} callsign={m.get('callsign')} "
                  f"slices={m.get('slices')} panadapters={m.get('panadapters')}")
    reply = next((l for l in seen if l.startswith("R1|")), None)
    if reply:
        print(f"   command channel answers (`ping` -> {reply})")
    else:
        print(f"   no answer to `ping`: {[l[:60] for l in seen[:4]]}")
    s.close(); udp.close()
    return True


def main():
    args = sys.argv[1:]
    path = TOKEN_FILE
    if "--token" in args:
        i = args.index("--token"); path = args[i + 1]; del args[i:i + 2]
    run = close_server = None
    secs = 20
    if "--run" in args:
        i = args.index("--run"); run = args[i + 1]; del args[i:i + 2]
    if "--secs" in args:
        i = args.index("--secs"); secs = int(args[i + 1]); del args[i:i + 2]
    if "--close-server" in args:
        args.remove("--close-server"); close_server = True
    want = (args[0] if args else "6600").lower()

    srv = Server(id_token(path))
    radios = srv.radios()
    for r in radios:
        print(f"   radio {r.get('radio_name') or r.get('name')} [{r['serial']}] {r.get('model')} "
              f"status={r.get('status')} public_ip={r.get('public_ip')} "
              f"tls={r.get('public_tls_port')} udp={r.get('public_udp_port')} "
              f"upnp={r.get('upnp_supported')} clients={r.get('gui_client_programs') or '-'}")
    r = next((r for r in radios if want in (r["serial"].lower(),
              (r.get("radio_name") or r.get("name") or "").lower(),
              r.get("callsign", "").lower())), None)
    if not r:
        sys.exit(f"no radio {want!r} on the account")
    if not ports(r):
        sys.exit("the radio has no public TLS port (no forward, no UPnP)")
    if run:
        # Hand a fresh handle to another client (tools/tls12test, the dial's
        # TLS 1.2 code on the Mac) while this keeps the server session open,
        # or closes it first with --close-server.
        udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); udp.bind(("", 0))
        handle = srv.connect(r["serial"], udp.getsockname()[1])
        if close_server:
            srv.s.close()
            print("   SmartLink server session closed before the radio link")
        import subprocess
        tls, _, _ = ports(r)
        print(f"   running {os.path.basename(run)} {r['public_ip']} {tls} wan <handle> {secs}")
        subprocess.run([run, r["public_ip"], str(tls), os.environ.get("TLS12_MODE", "wan"), handle, str(secs)])
        return
    ok13 = try_radio(srv, r, True)
    time.sleep(2)
    ok12 = try_radio(srv, r, False)
    time.sleep(2)
    gcm = try_radio(srv, r, False, "ECDHE-RSA-AES128-GCM-SHA256:ECDHE-RSA-AES256-GCM-SHA384")
    srv.s.close()
    print()
    if ok13:
        print("VERDICT: the radio speaks TLS 1.3 -> the dial's embedded-tls can do SmartLink.")
    elif ok12:
        print("VERDICT: the radio speaks TLS 1.2 only -> the dial needs a TLS 1.2 stack (mbedTLS)."
              + (" AES-GCM is accepted (ESP32-S3 has AES hardware)." if gcm else " AES-GCM refused."))
    else:
        print("VERDICT: no TLS link to the radio; see the lines above.")


if __name__ == "__main__":
    main()
