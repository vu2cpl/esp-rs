//! The settings web page, plus the captive-portal plumbing for setup mode.
//!
//! Setup mode (first boot, or the screen held while switching on): the dial
//! is an access point `vu2cpl-knob-dial-setup` / `vu2cpl1234` at 192.168.71.1.
//! A tiny DHCP server hands out addresses, a DNS responder answers every name
//! with 192.168.71.1 so phones pop the page up, and the HTTP server serves the
//! form.
//!
//! In normal mode only the HTTP server runs, on the dial's LAN address, so the
//! same page can change settings from any browser on the shack network.

use core::fmt::Write as _;

use embassy_net::{
    IpEndpoint, Ipv4Address, Stack,
    tcp::TcpSocket,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_time::{Duration, Timer};
use embedded_io_async::Write;
use heapless::String;

use crate::{
    settings::{self, Backend, Settings},
    shared,
};

pub const AP_PASS: &str = "vu2cpl1234";
/// Not the ESP default 192.168.4.1: the shack's Radio WireGuard VPN is
/// 192.168.4.0/24, so a phone with that VPN up sent the page to the gateway.
/// 192.168.71.0/24 is unused in the shack (vlan-setup address plan).
pub const AP_IP: Ipv4Address = Ipv4Address::new(192, 168, 71, 1);
pub const AP_IP_STR: &str = "192.168.71.1";

// ------------------------------------------------------------------ HTTP

/// One HTTP worker's memory (~15 KB), kept in PSRAM by main.rs: in the
/// task it came off core 0's stack, which Bluetooth needed (2026-11-25).
/// All-zero bytes are a valid value (empty buffers, an empty string), so
/// main.rs sets it up with `write_bytes(0)` rather than building it on the
/// stack first.
pub struct HttpMem {
    rx: [u8; 2048],
    tx: [u8; 4096],
    /// The request. Room for Safari's headers plus the HA token and the
    /// VPN keys.
    req: [u8; 4096],
    page: String<FORM_MAX>,
}

/// One HTTP worker; main.rs runs several so a phone's parallel
/// connectivity probes are all answered (with one worker the extra
/// connections were refused, the phone decided "no internet" and never
/// showed the page).
///
/// `captive`: in setup mode, any request for another host (a phone's probe
/// such as captive.apple.com or connectivitycheck.gstatic.com) gets a 302
/// to the settings page, which is what makes phones pop the page up.
pub async fn http_task(stack: Stack<'static>, captive: bool, mem: &'static mut HttpMem) -> ! {
    let HttpMem { rx, tx, req, page } = mem;
    loop {
        let mut sock = TcpSocket::new(stack, &mut rx[..], &mut tx[..]);
        sock.set_timeout(Some(Duration::from_secs(10)));
        if sock.accept(80).await.is_err() {
            continue;
        }
        if let Err(e) = handle(&mut sock, captive, req, page).await {
            log::debug!("http: {e:?}");
        }
        sock.close();
        let _ = sock.flush().await;
        Timer::after(Duration::from_millis(50)).await;
        sock.abort();
    }
}

async fn handle(
    sock: &mut TcpSocket<'_>,
    captive: bool,
    buf: &mut [u8; 4096],
    page: &mut String<FORM_MAX>,
) -> Result<(), embassy_net::tcp::Error> {
    // Read the request: headers, then Content-Length bytes of body.
    let mut n = 0;
    let mut body_at = None;
    loop {
        if n == buf.len() {
            break;
        }
        let r = sock.read(&mut buf[n..]).await?;
        if r == 0 {
            break;
        }
        n += r;
        if body_at.is_none()
            && let Some(p) = find(&buf[..n], b"\r\n\r\n")
        {
            body_at = Some(p + 4);
        }
        if let Some(b) = body_at {
            let head = core::str::from_utf8(&buf[..b]).unwrap_or("");
            let len = content_length(head);
            if n >= b + len {
                break;
            }
        }
    }
    // A firmware update: the body is the image, streamed into flash (it
    // is binary, so before any text handling).
    if let Some(b) = body_at
        && buf[..b].starts_with(b"POST /update")
    {
        let len = content_length(core::str::from_utf8(&buf[..b]).unwrap_or(""));
        let r = if len == 0 {
            Err("no Content-Length")
        } else {
            crate::ota::receive(len as u32, &mut buf[..], b..n, async |into: &mut [u8]| sock.read(into).await.map_err(|_| ()))
                .await
        };
        let msg: &str = match r {
            Ok(()) => "OK: firmware written and checked; the dial restarts into it now.",
            Err(e) => e,
        };
        send_text(sock, if r.is_ok() { "200 OK" } else { "400 Bad Request" }, msg).await?;
        if r.is_ok() {
            Timer::after(Duration::from_millis(1500)).await;
            esp_hal::system::software_reset();
        }
        return Ok(());
    }

    let req = core::str::from_utf8(&buf[..n]).unwrap_or("");
    let (head, body) = req.split_at(body_at.unwrap_or(n).min(req.len()));

    if captive {
        let host = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("host").then(|| v.trim())
            })
            .unwrap_or("");
        if host != AP_IP_STR {
            let mut h: String<160> = String::new();
            let _ = write!(
                h,
                "HTTP/1.1 302 Found\r\nLocation: http://{AP_IP_STR}/\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
            );
            sock.write_all(h.as_bytes()).await?;
            return sock.flush().await;
        }
    }

    if head.starts_with("POST /save") {
        let st = settings::from_form(body, shared::settings());
        let ok = shared::save_settings(st);
        let page = if ok { SAVED } else { SAVE_FAILED };
        send(sock, "200 OK", page.as_bytes()).await?;
        if ok {
            Timer::after(Duration::from_millis(800)).await;
            esp_hal::system::software_reset();
        }
        return Ok(());
    }

    // Health in one line of text, readable without the USB log (reading
    // that restarts the dial): `curl http://<dial>/status`.
    if head.starts_with("GET /status") {
        use core::sync::atomic::Ordering::Relaxed;
        let st = crate::radio::snapshot();
        // Built in the worker's page buffer: a local string here would sit
        // in every worker's task (core 0's stack space pays for those).
        let t = &mut *page;
        t.clear();
        {
            let note = shared::freeze_note();
            if !note.is_empty() {
                let _ = write!(t, "last freeze: {}\n", note.as_str());
            }
        }
        let _ = write!(
            t,
            "up {} s; last start: {}; guard re-arms: {}; wifi {} dBm; radio link {:?}; mode {}; freq {} Hz\n",
            embassy_time::Instant::now().as_secs(),
            shared::reset_reason().as_str(),
            shared::GUARD_REARMS.load(Relaxed),
            crate::radio::flexaudio::RSSI.load(Relaxed),
            st.link,
            crate::radio::mode_now(),
            st.freq_hz
        );
        return send(sock, "200 OK", t.as_bytes()).await;
    }

    // "Scan again": ask the task that owns the radio, wait for it (a scan
    // takes 2-3 s; audio pauses meanwhile), then show the form.
    if head.starts_with("GET /?scan") {
        shared::SCAN_DONE.reset();
        shared::SCAN.signal(());
        let _ = embassy_time::with_timeout(Duration::from_secs(8), shared::SCAN_DONE.wait()).await;
    }

    // Anything else (including phones' captive-portal probes) gets the form.
    form(&shared::settings(), page);
    send(sock, "200 OK", page.as_bytes()).await
}

async fn send_text(sock: &mut TcpSocket<'_>, status: &str, body: &str) -> Result<(), embassy_net::tcp::Error> {
    let mut h: String<160> = String::new();
    let _ = write!(
        h,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(h.as_bytes()).await?;
    sock.write_all(body.as_bytes()).await?;
    sock.flush().await
}

async fn send(sock: &mut TcpSocket<'_>, status: &str, body: &[u8]) -> Result<(), embassy_net::tcp::Error> {
    let mut head: String<160> = String::new();
    let _ = write!(
        head,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sock.write_all(head.as_bytes()).await?;
    sock.write_all(body).await?;
    sock.flush().await
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn content_length(head: &str) -> usize {
    head.lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
        })
        .unwrap_or(0)
}

/// HTML-escape into `out`.
fn esc<const N: usize>(out: &mut String<N>, v: &str) {
    for c in v.chars() {
        let ok = match c {
            '&' => out.push_str("&amp;").is_ok(),
            '<' => out.push_str("&lt;").is_ok(),
            '>' => out.push_str("&gt;").is_ok(),
            '"' => out.push_str("&quot;").is_ok(),
            c => out.push(c).is_ok(),
        };
        if !ok {
            break;
        }
    }
}

fn form(st: &Settings, p: &mut String<FORM_MAX>) {
    p.clear();
    let _ = p.push_str(FORM_HEAD);
    // Up to four Wi-Fi networks; the dial joins the strongest one it hears.
    let _ = p.push_str("<fieldset><legend>Wi-Fi networks</legend><p style=\"margin:.2em 0\"><small>The dial joins the strongest of these it hears, so home and a phone hotspot can both be here. Clear a name to forget that network. A blank password keeps the saved one; type <code>none</code> for an open network.</small></p>");
    for i in 0..settings::NETS {
        let (name, pass) = st.net(i);
        let n = ["", "2", "3", "4"][i];
        let _ = write!(p, "<label>Network {}<input name=ssid{n} maxlength=32 onfocus=\"t=this\"{} value=\"", i + 1, if i == 0 { " required" } else { "" });
        esc(p, name);
        let _ = write!(p, "\"></label><label>Password<input name=pass{n} type=password maxlength=63 placeholder=\"{}\"></label>", if pass.is_empty() { "" } else { "(unchanged)" });
    }
    // The networks the dial hears (2.4 GHz only): tap one to put its name in
    // the box last clicked, else the first empty one. Ten at most and lean
    // markup: the page has to fit FORM_MAX, and every worker's page buffer
    // comes off core 0's stack space.
    let nets = shared::nets();
    let _ = p.push_str("<script>function u(b){var f=b.form,e=window.t||[f.ssid,f.ssid2,f.ssid3,f.ssid4].find(x=>!x.value)||f.ssid;e.value=b.dataset.s}</script><style>.n{margin:.2em .3em .2em 0;padding:.3em .6em;font-size:.9em}</style><p style=\"margin:.2em 0\"><small>Networks the dial hears (2.4 GHz), strongest first. Tap one to put it in the box you last clicked. <a href=\"/?scan=1\" style=\"color:#58a6ff\">Scan again</a></small><br>");
    if nets.is_empty() {
        let _ = p.push_str("<small>(no scan yet)</small>");
    }
    for (name, dbm) in nets.iter().take(10) {
        let _ = p.push_str("<button type=button class=n data-s=\"");
        esc(p, name);
        let _ = p.push_str("\" onclick=\"u(this)\">");
        esc(p, name);
        let _ = write!(p, " {dbm}</button>");
    }
    let _ = p.push_str("</p></fieldset><fieldset><legend>Link</legend>");
    let _ = write!(
        p,
        "<label class=r><input type=radio name=backend value=flex{}> Flex direct (SmartSDR API, TCP 4992)</label>",
        if st.backend == Backend::Flex { " checked" } else { "" }
    );
    let _ = p.push_str("<label>Radio IP <small>(blank = find it by its broadcast; same subnet only)</small><input name=flex_host value=\"");
    esc(p, &st.flex_host);
    let _ = p.push_str("\" placeholder=\"192.168.1.x\"></label>");
    let _ = write!(
        p,
        "<label class=r><input type=checkbox name=flex_bind{}> Bind to the GUI client <small>(leave off unless tuning doesn't follow)</small></label>",
        if st.flex_bind { " checked" } else { "" }
    );
    let _ = write!(
        p,
        "<label class=r><input type=radio name=backend value=tci{}> AetherSDR TCI</label>",
        if st.backend == Backend::Tci { " checked" } else { "" }
    );
    let _ = p.push_str("<label>AetherSDR computer IP<input name=tci_host value=\"");
    esc(p, &st.tci_host);
    let _ = write!(p, "\" placeholder=\"192.168.1.x\"></label><label>TCI port<input name=tci_port inputmode=numeric value=\"{}\"></label></fieldset>", st.tci_port);
    let _ = write!(
        p,
        "<label class=r><input type=checkbox name=haptic{}> Haptic click on each detent</label><label class=r><input type=checkbox name=led_ring{}> LED ring</label>",
        if st.haptic { " checked" } else { "" },
        if st.led_ring { " checked" } else { "" }
    );
    // UberSDR: the server Receiver mode and its audio use.
    let _ = p.push_str(if crate::SITE {
        "<fieldset><legend>UberSDR <small>(Receiver mode)</small></legend><label>UberSDR server <small>(e.g. http://192.168.1.50:8080 or https://name.tunnel.ubersdr.org; or choose a public one on the dial: Choose receiver)</small><input name=uber_server maxlength=72 value=\""
    } else {
        "<fieldset><legend>UberSDR <small>(Receiver mode)</small></legend><label>UberSDR server <small>(blank = the shack's at home; away: https://your-name.tunnel.ubersdr.org)</small><input name=uber_server maxlength=72 value=\""
    });
    esc(p, &st.uber_server);
    let _ = p.push_str(if crate::SITE { "\" placeholder=\"http://192.168.1.50:8080\"></label></fieldset>" } else { "\" placeholder=\"http://192.168.1.x:8080\"></label></fieldset>" });
    // OpenWebRX: the receiver OWRX Receiver mode listens to.
    let _ = p.push_str(if crate::SITE {
        "<fieldset><legend>OpenWebRX <small>(OWRX Receiver mode)</small></legend><label>OpenWebRX receiver <small>(any OpenWebRX or OpenWebRX+, e.g. https://rf.siritech.net; the dial's list (Choose receiver) fills this in)</small><input name=owrx_server maxlength=72 value=\""
    } else {
        "<fieldset><legend>OpenWebRX <small>(OWRX Receiver mode)</small></legend><label>OpenWebRX receiver <small>(blank = the shack's at home; or any public one, e.g. https://rf.siritech.net; the dial's list fills this in)</small><input name=owrx_server maxlength=72 value=\""
    });
    esc(p, &st.owrx_server);
    let _ = p.push_str(if crate::SITE { "\" placeholder=\"https://rf.siritech.net\"></label>" } else { "\" placeholder=\"http://192.168.1.x:8874\"></label>" });
    let _ = p.push_str("</fieldset><fieldset><legend>This dial</legend><label>Your callsign or name <small>(names the dial: Bluetooth, the Flex station, the setup hotspot)</small><input name=callsign maxlength=12 value=\"");
    esc(p, &st.callsign);
    let _ = p.push_str("\" placeholder=\"VU2CPL\"></label><label>Your locator <small>(Maidenhead, e.g. MK83 or JO62qm: the receiver list shows distances from it, closest first)</small><input name=locator maxlength=6 value=\"");
    esc(p, &st.locator);
    let _ = p.push_str("\" placeholder=\"MK83\"></label></fieldset>");
    // The TX screen's meters (`meters.rs`): LP-700-Server (LP-500 / LP-700)
    // and spe-remote. The site build has no shack default behind a blank.
    if crate::SITE {
        let _ = write!(
            p,
            "<fieldset><legend>TX screen meters <small>(optional; IP or IP:port)</small></legend><label class=r><input type=checkbox name=lp700_on{}> LP-500 / LP-700 wattmeter (LP-700-Server)</label><label>LP-700-Server<input name=lp700_host maxlength=40 value=\"",
            if st.lp700_on { " checked" } else { "" }
        );
        esc(p, &st.lp700_host);
        let _ = write!(
            p,
            "\" placeholder=\"192.168.1.20:8089\"></label><label class=r><input type=checkbox name=spe_on{}> SPE Expert amplifier (spe-remote)</label><label>SPE server<input name=spe_host maxlength=40 value=\"",
            if st.spe_on { " checked" } else { "" }
        );
        esc(p, &st.spe_host);
        let _ = p.push_str("\" placeholder=\"192.168.1.20:8888\"></label></fieldset>");
    } else {
        let _ = p.push_str("<fieldset><legend>TX screen meters <small>(IP or IP:port)</small></legend><label>LP-700-Server <small>(blank = the shack's, port 8089)</small><input name=lp700_host maxlength=40 value=\"");
        esc(p, &st.lp700_host);
        let _ = p.push_str("\" placeholder=\"192.168.1.x:8089\"></label><label>SPE server (spe-remote) <small>(blank = the shack's, port 8888)</small><input name=spe_host maxlength=40 value=\"");
        esc(p, &st.spe_host);
        let _ = p.push_str("\" placeholder=\"192.168.1.x:8888\"></label></fieldset>");
    }
    // WireGuard: the Flex link away from home (`src/wg`). The keys come
    // from the dial's peer on the shack's Radio VPN (UniFi: VPN, VPN
    // Server, Radio, add a client; its config file has the values).
    let _ = p.push_str("<fieldset><legend>VPN tunnel <small>(Flex away from home, WireGuard)</small></legend>");
    for (v, name) in [(0u8, "Off"), (1, "Auto: only when the radio isn't reachable directly"), (2, "Always")] {
        let _ = write!(
            p,
            "<label class=r><input type=radio name=wg_mode value={v}{}> {name}</label>",
            if st.wg_mode == v { " checked" } else { "" }
        );
    }
    let _ = p.push_str("<label>Dial's tunnel address <small>(Address in its config)</small><input name=wg_addr maxlength=24 value=\"");
    esc(p, &st.wg_addr);
    let _ = p.push_str("\" placeholder=\"192.168.4.20/32\"></label><label>Dial's private key <small>(PrivateKey)</small><input name=wg_key type=password autocomplete=off maxlength=48 placeholder=\"");
    let _ = p.push_str(if st.wg_key.is_empty() { "" } else { "(unchanged)" });
    let _ = p.push_str("\"></label><label>Server's public key <small>(PublicKey under [Peer])</small><input name=wg_peer maxlength=48 value=\"");
    esc(p, &st.wg_peer);
    let _ = p.push_str("\"></label><label>Preshared key <small>(PresharedKey, if there is one; type none to remove)</small><input name=wg_psk type=password autocomplete=off maxlength=48 placeholder=\"");
    let _ = p.push_str(if st.wg_psk.is_empty() { "" } else { "(unchanged)" });
    let _ = p.push_str("\"></label><label>Server <small>(Endpoint)</small><input name=wg_endpoint maxlength=64 value=\"");
    esc(p, &st.wg_endpoint);
    let _ = p.push_str(if crate::SITE { "\" placeholder=\"vpn.example.net:51820\"></label></fieldset>" } else { "\" placeholder=\"vu2cpl.ddns.net:51821\"></label></fieldset>" });
    // SmartLink: the Flex link away from home without the VPN
    // (`crate::smartlink`). The token is a refresh token from a sign-in on
    // the Mac; the account password never comes to the dial.
    let _ = p.push_str("<fieldset><legend>SmartLink <small>(Flex away from home, FlexRadio account)</small></legend>");
    for (v, name) in [(0u8, "Off"), (1, "Auto: only when the radio isn't reachable directly or by VPN"), (2, "Always")] {
        let _ = write!(
            p,
            "<label class=r><input type=radio name=sl_mode value={v}{}> {name}</label>",
            if st.sl_mode == v { " checked" } else { "" }
        );
    }
    let _ = p.push_str("<label>Radio <small>(its SmartLink name, serial or callsign; blank = the account's first radio)</small><input name=sl_radio maxlength=24 value=\"");
    esc(p, &st.sl_radio);
    let _ = p.push_str("\" placeholder=\"6600\"></label>");
    let _ = p.push_str(if crate::SITE {
        "<label>Account token <small>(from <code>python3 install.py --smartlink</code>, which asks for the FlexRadio account and prints it; type none to remove)</small>"
    } else {
        "<label>Account token <small>(the refresh token from <code>rx-hub smartlink-login</code>; type none to remove)</small>"
    });
    let _ = p.push_str("<input name=sl_token type=password autocomplete=off maxlength=96 placeholder=\"");
    let _ = p.push_str(if st.sl_token.is_empty() { "" } else { "(unchanged)" });
    let _ = p.push_str("\"></label></fieldset>");
    // The site build has no HA page.
    if !crate::SITE {
        // Home Assistant: the HA page on the dial.
        let _ = p.push_str("<fieldset><legend>Home Assistant <small>(the HA page)</small></legend><label>HA address <small>(blank = HA page off)</small><input name=ha_host value=\"");
        esc(p, &st.ha_host);
        let _ = write!(p, "\" placeholder=\"192.168.1.x\"></label><label>HA port<input name=ha_port inputmode=numeric value=\"{}\"></label>", st.ha_port);
        let _ = p.push_str("<label>Long-lived access token <small>(HA: your profile, Security tab, Long-lived access tokens, Create token)</small><input name=ha_token type=password autocomplete=off placeholder=\"");
        let _ = p.push_str(if st.ha_token.is_empty() { "" } else { "(unchanged)" });
        let _ = p.push_str("\"></label><p><small>Pages and entities come from HA labels: create a label named <code>Dial: Shack</code> (any name after <code>Dial:</code>) and add it to entities. Each label is one page. The token's user must be an HA admin.</small></p></fieldset>");
    }
    let _ = p.push_str(FORM_END);
    // Firmware updates (`crate::ota`): its own box, outside the settings
    // form. The page sends a merged image's app part only (from 0x10000),
    // so install/knob-dial-site.bin works too.
    let _ = write!(
        p,
        "<fieldset><legend>Firmware <small>({} {} build)</small></legend><p style=\"margin:.2em 0\"><small>Choose a firmware .bin. The dial checks it, installs it and restarts; the settings stay. If the new firmware fails to start it goes back to this one.</small></p><input type=file id=fw accept=.bin><p><button type=button onclick=up()>Install firmware</button></p><p id=fs></p></fieldset>",
        crate::ota::VERSION,
        crate::ota::BUILD
    );
    let _ = p.push_str(FW_SCRIPT);
    if p.push_str("</body></html>").is_err() {
        log::warn!("setup page: longer than {FORM_MAX} bytes, cut short");
    }
}

const FORM_MAX: usize = 12288;

const FORM_HEAD: &str = "<!doctype html><html><head><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Knob Dial setup</title><style>body{font:16px -apple-system,system-ui,sans-serif;max-width:30em;margin:0 auto;padding:16px;background:#0d1117;color:#e6edf3}h1{font-size:1.3em}label{display:block;margin:.8em 0}input:not([type=radio]):not([type=checkbox]){display:block;width:100%;box-sizing:border-box;padding:.5em;margin-top:.3em;background:#161b22;color:#e6edf3;border:1px solid #30363d;border-radius:6px}code{color:#79c0ff}fieldset{border:1px solid #30363d;border-radius:6px;margin:1em 0}small{color:#8b949e}button{padding:.7em 1.4em;background:#238636;color:#fff;border:0;border-radius:6px;font-size:1em}</style></head><body><h1>Knob Dial setup</h1><form method=post action=/save>";
const FORM_END: &str = "<button type=submit>Save and restart</button></form>";
/// Upload with progress; a merged image (partition table magic 0xAA 0x50 at
/// 0x8000) is cut to its app part.
const FW_SCRIPT: &str = "<script>function up(){var f=document.getElementById('fw').files[0],s=document.getElementById('fs');if(!f){s.textContent='Choose a file first.';return}f.slice(0,0x8002).arrayBuffer().then(function(a){var b=new Uint8Array(a),d=f;if(f.size>0x10000&&b[0x8000]==0xAA&&b[0x8001]==0x50)d=f.slice(0x10000);var x=new XMLHttpRequest();x.open('POST','/update');x.upload.onprogress=function(e){s.textContent='Sending '+Math.round(e.loaded*100/e.total)+'%'};x.onload=function(){s.textContent=x.responseText};x.onerror=function(){s.textContent='The upload failed.'};s.textContent='Sending';x.send(d)})}</script>";
const SAVED: &str = "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width\"><body style=\"font:16px system-ui;background:#0d1117;color:#e6edf3;padding:16px\"><h1>Saved</h1><p>The dial is restarting and will join your Wi-Fi. Its address shows on its screen.</p>";
const SAVE_FAILED: &str = "<!doctype html><meta charset=utf-8><body style=\"font:16px system-ui;padding:16px\"><h1>Could not save</h1><p>Writing the settings to flash failed. Check the serial log.</p>";

// ------------------------------------------------------------------ DNS

/// Answer every A query with the AP address (captive-portal detection).
pub async fn dns_task(stack: Stack<'static>) -> ! {
    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx = [0u8; 512];
    let mut tx = [0u8; 512];
    let mut sock = UdpSocket::new(stack, &mut rx_meta, &mut rx, &mut tx_meta, &mut tx);
    sock.bind(53).expect("dns bind");
    let mut q = [0u8; 512];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut q).await else { continue };
        if n < 12 {
            continue;
        }
        // Find the end of the question (QNAME, then QTYPE+QCLASS).
        let mut i = 12;
        while i < n && q[i] != 0 {
            i += q[i] as usize + 1;
        }
        let qend = i + 5;
        if qend > n || qend + 16 > q.len() {
            continue;
        }
        let mut r = [0u8; 512];
        r[..qend].copy_from_slice(&q[..qend]);
        r[2] = 0x81; // response, recursion desired
        r[3] = 0x80; // recursion available, no error
        r[8..12].fill(0); // no authority / additional
        // Only A (IPv4) questions get an answer. AAAA/HTTPS/etc. get a clean
        // "no records" reply: an A record in answer to them is malformed.
        let qtype = u16::from_be_bytes([q[qend - 4], q[qend - 3]]);
        if qtype != 1 {
            r[6] = 0;
            r[7] = 0;
            let _ = sock.send_to(&r[..qend], from.endpoint).await;
            continue;
        }
        r[6] = 0; // ANCOUNT = 1
        r[7] = 1;
        let a = [
            0xC0, 0x0C, // name: pointer to the question
            0x00, 0x01, 0x00, 0x01, // A, IN
            0x00, 0x00, 0x00, 0x3C, // TTL 60 s
            0x00, 0x04, // RDLENGTH
        ];
        r[qend..qend + 12].copy_from_slice(&a);
        r[qend + 12..qend + 16].copy_from_slice(&AP_IP.octets());
        let _ = sock.send_to(&r[..qend + 16], from.endpoint).await;
    }
}

// ------------------------------------------------------------------ DHCP

/// Minimal DHCP server for the setup AP: offers .2..=.9 in the AP subnet, the dial
/// as router and DNS, and remembers nothing beyond the last few MACs.
pub async fn dhcp_task(stack: Stack<'static>) -> ! {
    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx = [0u8; 1024];
    let mut tx = [0u8; 1024];
    let mut sock = UdpSocket::new(stack, &mut rx_meta, &mut rx, &mut tx_meta, &mut tx);
    sock.bind(67).expect("dhcp bind");
    let mut leases: [[u8; 6]; 8] = [[0; 6]; 8];
    let mut next = 0usize;
    let mut req = [0u8; 600];
    loop {
        let Ok((n, _)) = sock.recv_from(&mut req).await else { continue };
        if n < 240 || req[0] != 1 || req[236..240] != [99, 130, 83, 99] {
            continue;
        }
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&req[28..34]);
        let Some(msg_type) = dhcp_opt(&req[240..n], 53).and_then(|o| o.first().copied()) else { continue };
        let reply_type = match msg_type {
            1 => 2, // DISCOVER -> OFFER
            3 => 5, // REQUEST -> ACK
            _ => continue,
        };
        let slot = match leases.iter().position(|l| *l == mac) {
            Some(s) => s,
            None => {
                let s = next;
                leases[s] = mac;
                next = (next + 1) % leases.len();
                s
            }
        };
        let a = AP_IP.octets();
        let ip = [a[0], a[1], a[2], 2 + slot as u8];

        let mut r = [0u8; 400];
        r[0] = 2; // BOOTREPLY
        r[1] = 1;
        r[2] = 6;
        r[4..8].copy_from_slice(&req[4..8]); // xid
        r[10..12].copy_from_slice(&req[10..12]); // flags
        r[16..20].copy_from_slice(&ip); // yiaddr
        r[20..24].copy_from_slice(&AP_IP.octets()); // siaddr
        r[28..44].copy_from_slice(&req[28..44]); // chaddr
        r[236..240].copy_from_slice(&[99, 130, 83, 99]);
        let ap = AP_IP.octets();
        let opts: &[&[u8]] = &[
            &[53, 1, reply_type],
            &[54, 4, ap[0], ap[1], ap[2], ap[3]],
            &[51, 4, 0, 0, 0x0E, 0x10], // lease 1 h
            &[1, 4, 255, 255, 255, 0],
            &[3, 4, ap[0], ap[1], ap[2], ap[3]],
            &[6, 4, ap[0], ap[1], ap[2], ap[3]],
            // RFC 8910 captive-portal URI: newer iOS/Android open it directly.
            &CAPTIVE_OPT,
            &[255],
        ];
        let mut i = 240;
        for o in opts {
            r[i..i + o.len()].copy_from_slice(o);
            i += o.len();
        }
        let to = IpEndpoint::new(Ipv4Address::BROADCAST.into(), 68);
        let _ = sock.send_to(&r[..i.max(300)], to).await;
    }
}

const CAPTIVE_URI: &[u8] = b"http://192.168.71.1/";
const CAPTIVE_OPT: [u8; 2 + CAPTIVE_URI.len()] = {
    let mut o = [0u8; 2 + CAPTIVE_URI.len()];
    o[0] = 114;
    o[1] = CAPTIVE_URI.len() as u8;
    let mut i = 0;
    while i < CAPTIVE_URI.len() {
        o[2 + i] = CAPTIVE_URI[i];
        i += 1;
    }
    o
};

fn dhcp_opt(opts: &[u8], code: u8) -> Option<&[u8]> {
    let mut i = 0;
    while i + 1 < opts.len() {
        let c = opts[i];
        if c == 255 {
            break;
        }
        if c == 0 {
            i += 1;
            continue;
        }
        let len = opts[i + 1] as usize;
        let v = opts.get(i + 2..i + 2 + len)?;
        if c == code {
            return Some(v);
        }
        i += 2 + len;
    }
    None
}
