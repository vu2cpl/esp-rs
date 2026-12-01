//! UberSDR over Bluetooth LE: the same link as [`super::uber`] without the
//! USB cable. The UberSDR v2 page (SDR Control -> Dial, link "Bluetooth")
//! connects with Web Bluetooth (Chrome or Edge, on an https page).
//!
//! madpsy's GATT layout (ubersdr_dial `docs/PROTOCOL.md`; the page's side is
//! `dial.js` in ka9q_ubersdr), service `89540001-8c77-4d5f-9411-e7534b50c873`:
//! - `…0002` input, notify, dial -> page: `[code][value i8]` records;
//! - `…0003` state, `…0004` name, `…0005` spec: written by the page, the
//!   same payloads as the USB frames of those types.
//!
//! Writes go to [`super::uber`] as frames ([`uber::BLE_IN`]), which keeps one
//! copy of the record handling; its input records come back here
//! ([`uber::BLE_OUT`]) while a page is connected over Bluetooth. A
//! connection counts as the page's HELLO, a disconnect as its BYE.

extern crate alloc;
use core::sync::atomic::Ordering;

use bt_hci::controller::ExternalController;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_time::{Duration, Timer};
use esp_radio::ble::controller::BleConnector;
use heapless::Vec;
use trouble_host::prelude::*;

use super::uber::{self, BLE_IN, BLE_OUT, VIA_BLE};

/// The page only lists dials that advertise this service.
const SERVICE_LE: [u8; 16] = [
    0x73, 0xc8, 0x50, 0x4b, 0x53, 0xe7, 0x11, 0x94, 0x5f, 0x4d, 0x77, 0x8c, 0x01, 0x00, 0x54, 0x89,
];

/// The name Chrome's picker shows ("VU2CPL Knob Dial", `name.rs`).
fn ble_name() -> &'static str {
    alloc::boxed::Box::leak(alloc::boxed::Box::new(crate::name::label())).as_str()
}

#[gatt_server(connections_max = 1)]
struct Server {
    dial: DialService,
}

#[gatt_service(uuid = "89540001-8c77-4d5f-9411-e7534b50c873")]
struct DialService {
    // The same properties as madpsy's dial (input READ | NOTIFY, records
    // WRITE | WRITE_NR). With WRITE alone, Chrome on macOS failed every
    // 172-byte waterfall line before sending it, and the page fell back to
    // 20-byte pieces (<1 line/s). With WRITE_NR whole lines go (2026-11-25).
    #[characteristic(uuid = "89540002-8c77-4d5f-9411-e7534b50c873", read, notify)]
    input: Vec<u8, 40>,
    #[characteristic(uuid = "89540003-8c77-4d5f-9411-e7534b50c873", write, write_without_response)]
    state: Vec<u8, 32>,
    #[characteristic(uuid = "89540004-8c77-4d5f-9411-e7534b50c873", write, write_without_response)]
    name: Vec<u8, 32>,
    #[characteristic(uuid = "89540005-8c77-4d5f-9411-e7534b50c873", write, write_without_response)]
    spec: Vec<u8, 176>,
}

// From the coexistence library esp-radio links with `coex` (esp-radio keeps
// its own binding private). 0 = prefer Wi-Fi, 1 = Bluetooth, 2 = balance.
unsafe extern "C" {
    fn coex_preference_set(prefer: u32) -> i32;
}

/// A page is connected over Bluetooth.
static PAGE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Who gets the radio first. While a page is connected, Bluetooth: the page
/// sends state and waterfall lines many times a second, and HA / the meters
/// can wait a little (madpsy's dial has Wi-Fi off in this mode altogether).
/// In Flex TRX and UberSDR Receiver, Wi-Fi: they stream audio over it and
/// Bluetooth only advertises (on "balance" the Flex's 197 kB/s lost a
/// quarter of its packets and transmit audio hardly got out, 2026-11-25).
/// Otherwise balance.
pub fn coex_update() {
    let page = PAGE.load(core::sync::atomic::Ordering::Relaxed);
    let streaming = matches!(super::mode_now(), 2 | 3 | 4);
    let pref = if page { 1 } else if streaming { 0 } else { 2 };
    let r = unsafe { coex_preference_set(pref) };
    if r != 0 {
        log::warn!("ble: coex preference: {r}");
    }
}

fn prefer_bt(on: bool) {
    PAGE.store(on, core::sync::atomic::Ordering::Relaxed);
    coex_update();
}

fn frame(t: u8, p: &[u8]) {
    let mut v: Vec<u8, 176> = Vec::new();
    let _ = v.extend_from_slice(&p[..p.len().min(176)]);
    // The record task drains this quickly; a full queue drops a spectrum
    // line, never blocks the radio.
    let _ = BLE_IN.try_send((t, v));
}

pub async fn run(bt: esp_hal::peripherals::BT<'static>) -> ! {
    let connector = match BleConnector::new(bt, Default::default()) {
        Ok(c) => c,
        Err(e) => {
            log::warn!("ble: init failed: {e:?}");
            loop {
                Timer::after(Duration::from_secs(3600)).await;
            }
        }
    };
    let controller: ExternalController<_, 4> = ExternalController::new(connector);
    let mut resources: HostResources<_, DefaultPacketPool, 1, 2> = HostResources::new();
    // A static random address from the chip's MAC (top two bits set). The
    // low byte is bumped when the GATT table changes: macOS caches a
    // device's table by address (2 = write-without-response added).
    let mac = esp_hal::efuse::base_mac_address();
    let m = mac.as_bytes();
    let addr = Address::random([m[5].wrapping_add(2), m[4], m[3], m[2], m[1], m[0] | 0xc0]);
    let stack = trouble_host::new(controller, &mut resources).set_random_address(addr).build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let name = ble_name();
    let server = match Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name,
        appearance: &appearance::UNKNOWN,
    })) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("ble: GATT table: {e:?}");
            loop {
                Timer::after(Duration::from_secs(3600)).await;
            }
        }
    };
    log::info!("ble: up as {name}, {addr:?}, heap free {} B", esp_alloc::HEAP.free());

    // Advertising runs in every mode, not only UberSDR's. Three builds with
    // Bluetooth idle (not started, or started and not advertising) joined
    // Wi-Fi and then reached nothing (TCP timeouts and resets, no DNS); the
    // same code advertising worked on the same AP (2026-12-01). Not
    // understood; keep it advertising.
    let app = async {
        loop {
            let mut adv = [0u8; 31];
            let adv_n = AdStructure::encode_slice(
                &[
                    AdStructure::Flags(LE_GENERAL_DISCOVERABLE | BR_EDR_NOT_SUPPORTED),
                    AdStructure::CompleteServiceUuids128(&[SERVICE_LE]),
                ],
                &mut adv,
            )
            .unwrap_or(0);
            let mut scan = [0u8; 31];
            let scan_n = AdStructure::encode_slice(&[AdStructure::CompleteLocalName(name.as_bytes())], &mut scan).unwrap_or(0);
            let params = AdvertisementParameters {
                interval_min: Duration::from_millis(100),
                interval_max: Duration::from_millis(200),
                ..Default::default()
            };
            let adv = match peripheral
                .advertise(&params, Advertisement::ConnectableScannableUndirected { adv_data: &adv[..adv_n], scan_data: &scan[..scan_n] })
                .await
            {
                Ok(a) => a,
                Err(e) => {
                    log::warn!("ble: advertise: {e:?}");
                    Timer::after(Duration::from_secs(2)).await;
                    continue;
                }
            };
            let conn = match adv.accept().await.map(|c| c.with_attribute_server(&server)) {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => {
                    log::warn!("ble: attribute server: {e:?}");
                    continue;
                }
                Err(e) => {
                    log::warn!("ble: accept: {e:?}");
                    continue;
                }
            };
            log::info!("ble: page connected, ATT MTU {}", conn.raw().att_mtu());
            while BLE_OUT.try_receive().is_ok() {}
            VIA_BLE.store(true, Ordering::Relaxed);
            prefer_bt(true);
            frame(uber::HELLO, &[1]);

            // Writes seen (state, spec pieces, spec bytes), logged every 5 s.
            let ct = core::cell::Cell::new([0u32; 3]);
            let events = async {
                // A short connection interval, as madpsy's dial asks: the
                // computer's default (30-50 ms) can't carry the waterfall
                // and the state, one write per interval.
                let want = RequestedConnParams {
                    min_connection_interval: Duration::from_micros(7_500),
                    max_connection_interval: Duration::from_micros(15_000),
                    max_latency: 0,
                    supervision_timeout: Duration::from_secs(4),
                    ..Default::default()
                };
                // Asked a few seconds in, not at once: the page sets up and
                // sends its first waterfall line meanwhile (a line refused
                // then makes it send 20-byte pieces for good).
                let mut asked = false;
                let ask_at = embassy_time::Instant::now() + Duration::from_secs(3);
                loop {
                    if !asked && embassy_time::Instant::now() >= ask_at {
                        asked = true;
                        if let Err(e) = conn.raw().update_connection_params(&stack, &want).await {
                            log::warn!("ble: interval request: {e:?}");
                        }
                    }
                    let ev = if asked {
                        conn.next().await
                    } else {
                        match select(conn.next(), Timer::at(ask_at)).await {
                            Either::First(ev) => ev,
                            Either::Second(()) => continue,
                        }
                    };
                    match ev {
                        GattConnectionEvent::ConnectionParamsUpdated { conn_interval, peripheral_latency, .. } => {
                            log::info!(
                                "ble: interval {} us, latency {peripheral_latency}, ATT MTU {}",
                                conn_interval.as_micros(),
                                conn.raw().att_mtu()
                            );
                        }
                        GattConnectionEvent::Disconnected { reason } => {
                            log::info!("ble: page gone: {reason:?}");
                            break;
                        }
                        GattConnectionEvent::RequestConnectionParams(req) => {
                            let _ = req.accept(None, &stack).await;
                        }
                        GattConnectionEvent::Gatt { event } => match event {
                            GattEvent::Write(ev) => {
                                let h = ev.handle();
                                match ev.accept() {
                                    Ok(r) => r.send().await,
                                    Err(e) => log::warn!("ble: write reply: {e:?}"),
                                }
                                let d = &server.dial;
                                let mut c = ct.get();
                                if h == d.state.handle {
                                    c[0] += 1;
                                    if let Ok(v) = server.get(&d.state) {
                                        frame(uber::STATE, &v);
                                    }
                                } else if h == d.name.handle {
                                    if let Ok(v) = server.get(&d.name) {
                                        frame(uber::NAME_T, &v);
                                    }
                                } else if h == d.spec.handle
                                    && let Ok(v) = server.get(&d.spec)
                                {
                                    c[1] += 1;
                                    c[2] += v.len() as u32;
                                    frame(uber::SPEC, &v);
                                }
                                ct.set(c);
                            }
                            other => {
                                if let Ok(r) = other.accept() {
                                    r.send().await;
                                }
                            }
                        },
                        _ => {}
                    }
                }
            };
            let notify = async {
                loop {
                    let out = BLE_OUT.receive().await;
                    if let Err(e) = server.dial.input.notify(&conn, &out, false).await {
                        log::warn!("ble: notify: {e:?}");
                    }
                }
            };
            let stats = async {
                loop {
                    Timer::after(Duration::from_secs(5)).await;
                    let c = ct.replace([0; 3]);
                    log::info!("ble: 5 s: {} state, {} spec writes ({} B), ATT MTU {}", c[0], c[1], c[2], conn.raw().att_mtu());
                }
            };
            match select3(events, notify, stats).await {
                Either3::First(()) | Either3::Second(()) | Either3::Third(()) => {}
            }
            prefer_bt(false);
            VIA_BLE.store(false, Ordering::Relaxed);
            frame(uber::BYE, &[]);
        }
    };

    // `app` never ends, so only the host can.
    let Either::First(r) = select(runner.run(), app).await;
    log::warn!("ble: host stopped: {r:?}");
    // The host failed; the rest of the dial carries on without Bluetooth.
    VIA_BLE.store(false, Ordering::Relaxed);
    loop {
        Timer::after(Duration::from_secs(3600)).await;
    }
}
