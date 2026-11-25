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

use core::sync::atomic::Ordering;

use bt_hci::controller::ExternalController;
use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Timer};
use esp_radio::ble::controller::BleConnector;
use heapless::Vec;
use trouble_host::prelude::*;

use super::uber::{self, BLE_IN, BLE_OUT, VIA_BLE};

/// The page only lists dials that advertise this service.
const SERVICE_LE: [u8; 16] = [
    0x73, 0xc8, 0x50, 0x4b, 0x53, 0xe7, 0x11, 0x94, 0x5f, 0x4d, 0x77, 0x8c, 0x01, 0x00, 0x54, 0x89,
];

/// The name Chrome's picker shows.
const NAME: &str = "VU2CPL Knob Dial";

#[gatt_server(connections_max = 1)]
struct Server {
    dial: DialService,
}

#[gatt_service(uuid = "89540001-8c77-4d5f-9411-e7534b50c873")]
struct DialService {
    #[characteristic(uuid = "89540002-8c77-4d5f-9411-e7534b50c873", notify)]
    input: Vec<u8, 40>,
    #[characteristic(uuid = "89540003-8c77-4d5f-9411-e7534b50c873", write)]
    state: Vec<u8, 32>,
    #[characteristic(uuid = "89540004-8c77-4d5f-9411-e7534b50c873", write)]
    name: Vec<u8, 32>,
    #[characteristic(uuid = "89540005-8c77-4d5f-9411-e7534b50c873", write)]
    spec: Vec<u8, 176>,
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
    // A static random address from the chip's MAC (top two bits set).
    let mac = esp_hal::efuse::base_mac_address();
    let m = mac.as_bytes();
    let addr = Address::random([m[5], m[4], m[3], m[2], m[1], m[0] | 0xc0]);
    let stack = trouble_host::new(controller, &mut resources).set_random_address(addr).build();
    let mut runner = stack.runner();
    let mut peripheral = stack.peripheral();
    let server = match Server::new_with_config(GapConfig::Peripheral(PeripheralConfig {
        name: NAME,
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
    log::info!("ble: up as {NAME}, {addr:?}, heap free {} B", esp_alloc::HEAP.free());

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
            let scan_n = AdStructure::encode_slice(&[AdStructure::CompleteLocalName(NAME.as_bytes())], &mut scan).unwrap_or(0);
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
            log::info!("ble: page connected");
            while BLE_OUT.try_receive().is_ok() {}
            VIA_BLE.store(true, Ordering::Relaxed);
            frame(uber::HELLO, &[1]);

            let events = async {
                loop {
                    match conn.next().await {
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
                                if h == d.state.handle {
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
                                    frame(uber::SPEC, &v);
                                }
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
            match select(events, notify).await {
                Either::First(()) | Either::Second(()) => {}
            }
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
