# Flex probe scripts (Mac)

Small Python scripts used while building Flex TRX (2026-11-25). They talk to
the 6600 at <flex-ip>:4992 from the Mac. None of them transmits.

| Script | What it does |
| --- | --- |
| `state.py` | Read-only: free slices / panadapters, connected GUI clients, slices and their owners, the transmit state. |
| `cleanup.py` | Removes slices whose owning client is no longer connected (orphans a GUI client leaves when it removed its panadapter). Checks the connected-client list first. |
| `gui.py` | The prototype of the dial as a GUI client: registers, creates `remote_audio_rx`, counts the UDP streams, saves 4 s of audio. It takes a client seat and a slice while it runs. |
| `panprobe.py` | A GUI client with **its own id** (never the dial's: the radio drops the dial as a duplicate): measures the panadapter and waterfall stream sizes at 240 points. Takes a client seat for ~15 s; run `cleanup.py` after. |
| `sink.py <seconds>` | Counts the packets of the dial's dry transmit test (`UPLINK_TEST` in `src/radio/flexaudio.rs`) on UDP 9999. |

Run with `python3 tools/flex/state.py`. **Never send `client gui list`:** the
radio takes "list" as a client id and registers the sender as a GUI client.
