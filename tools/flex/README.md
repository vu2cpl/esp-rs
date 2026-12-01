# Flex probe scripts (Mac)

Small Python scripts used while building Flex TRX (2026-11-25). They talk to
the Flex at $FLEX_IP:4992 from the Mac (set `FLEX_IP`) (`smartlink_probe.py`: over SmartLink). None of them transmits.

| Script | What it does |
| --- | --- |
| `state.py` | Read-only: free slices / panadapters, connected GUI clients, slices and their owners, the transmit state. |
| `cleanup.py` | Removes slices whose owning client is no longer connected (orphans a GUI client leaves when it removed its panadapter). Checks the connected-client list first. |
| `gui.py` | The prototype of the dial as a GUI client: registers, creates `remote_audio_rx`, counts the UDP streams, saves 4 s of audio. It takes a client seat and a slice while it runs. |
| `panprobe.py` | A GUI client with **its own id** (never the dial's: the radio drops the dial as a duplicate): measures the panadapter and waterfall stream sizes at 240 points. Takes a client seat for ~15 s; run `cleanup.py` after. |
| `smartlink_probe.py [radio]` | SmartLink end to end with rx-hub's saved sign-in: Auth0, SmartLink server, the radio's TLS port (tries TLS 1.3 only, then 1.2, then 1.2 AES-GCM), `wan validate`, `ping`. Prints each TLS version / cipher and a verdict for the dial. No GUI client, no UDP; leaves nothing on the radio. Needs `~/projects/rx-hub/smartlink.token` (`rx-hub smartlink-login`). `--run PROG [--secs N] [--close-server]` gets one handle and runs `tools/tls12test` with it instead (`TLS12_MODE=wan|gui|state`: validate only, the dial's Flex TRX opening with a test client id, or the radio's clients and slices). |
| `meters.py` | Read-only: the radio's meter list (ids, names, units; the TX meters FWDPWR, REFPWR, SWR) and 3 s of meter packets (class 0x8002) decoded. Not a GUI client; leaves nothing on the radio. |
| `sink.py <seconds>` | Counts the packets of the dial's dry transmit test (`UPLINK_TEST` in `src/radio/flexaudio.rs`) on UDP 9999. |

Run with `python3 tools/flex/state.py`. **Never send `client gui list`:** the
radio takes "list" as a client id and registers the sender as a GUI client.
