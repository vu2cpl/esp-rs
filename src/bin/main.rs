//! ESP Dial: a Flex / AetherSDR tuning dial on the Guition JC3636K718C
//! (ESP32-S3, 1.85" 360x360 ST77916 round display, rotary knob).
//! Pin map and sources: docs/hardware.md.

#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]

extern crate alloc;

use embassy_executor::Spawner;
use embassy_net::{Ipv4Cidr, Runner, Stack, StackResources, StaticConfigV4};
use embassy_time::{Duration, Timer};
use esp_backtrace as _;
use esp_hal::{
    system::Stack as CoreStack,
    analog::adc::{Adc, AdcCalCurve, AdcConfig, Attenuation},
    Async,
    clock::CpuClock,
    dma_rx_buffer, dma_tx_buffer,
    gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull},
    i2c::master::{Config as I2cConfig, I2c},
    psram::Psram,
    rmt::Rmt,
    spi::{
        Mode as SpiMode,
        master::{Config as SpiConfig, Spi},
    },
    time::Rate,
    timer::timg::TimerGroup,
};
use esp_hal_smartled::{RmtSmartLeds, WS2812_TIMING, buffer_size, color_order};
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config as WifiConfig, Interface, WifiController, ap::AccessPointConfig,
    sta::{ScanMethod, StationConfig},
};
use esp_storage::FlashStorage;
use esp_dial::{
    display::{DMA_CHUNK, FB_BYTES, Frame, Panel},
    battery, ha, hw, portal, radio,
    settings::{Backend, Settings},
    shared, ui,
};
use log::{info, warn};
use smart_leds::{RGB8, SmartLedsWrite};
use static_cell::StaticCell;

// The project name tells the shack build from the site build: an update over
// Wi-Fi must carry the same one (`esp_dial::ota::PROJECT`).
esp_bootloader_esp_idf::esp_app_desc!(
    env!("CARGO_PKG_VERSION"),
    esp_dial::ota::PROJECT,
    esp_bootloader_esp_idf::BUILD_TIME,
    esp_bootloader_esp_idf::BUILD_DATE,
    esp_bootloader_esp_idf::ESP_IDF_COMPATIBLE_VERSION,
    esp_bootloader_esp_idf::MMU_PAGE_SIZE,
    0,
    u16::MAX,
    esp_bootloader_esp_idf::SECURE_VERSION
);

macro_rules! mk_static {
    ($t:ty, $val:expr) => {{
        static STATIC_CELL: StaticCell<$t> = StaticCell::new();
        STATIC_CELL.init($val)
    }};
}

#[allow(clippy::large_stack_frames, reason = "one-off setup in main")]
/// After a panic, once esp-backtrace has printed the message and the
/// backtrace: restart the dial. Before 2026-11-27 a panic halted it, and
/// away from home a frozen dial needed someone to power it off and on.
/// The pause keeps a crash at boot from looping too fast and leaves time
/// for the log to go out.
#[unsafe(no_mangle)]
extern "Rust" fn custom_halt() -> ! {
    esp_println::println!("panic: restarting in 2 s");
    esp_hal::delay::Delay::new().delay_millis(2000);
    esp_hal::system::software_reset()
}

#[esp_rtos::main]
async fn main(spawner: Spawner) -> ! {
    // Our own log writer: esp-println's waits with interrupts off (see shared.rs).
    shared::log_init();
    let peripherals = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));

    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 73744);
    // 55 KB (47 earlier on 2026-12-01): HA's socket buffers moved to PSRAM,
    // and the 8 KB they gave back goes to the heap SmartLink's sign-in and
    // Wi-Fi share. Core 0's stack (what static RAM leaves) must stay over
    // ~17.5 KB.
    esp_alloc::heap_allocator!(size: 55 * 1024);

    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0, peripherals.FROM_CPU_INTR0);
    info!("esp-dial {} starting", env!("CARGO_PKG_VERSION"));
    {
        use core::fmt::Write as _;
        let mut r: heapless::String<32> = heapless::String::new();
        let _ = write!(r, "{:?}", esp_hal::system::reset_reason());
        info!("reset reason: {r}");
        shared::set_reset_reason(&r);
        // What the guard saw at the last freeze (kept over its restart).
        let d = unsafe { core::ptr::addr_of!(DIAG).read() };
        if d[0] == DIAG_MAGIC {
            let mut n: heapless::String<128> = heapless::String::new();
            let _ = write!(
                n,
                "freezes {}; clock moved {} then {}; systimer conf {:08x}; clk_en0 {:08x}; timg0 cfg {:08x} alarm {:08x}; repair tried {}",
                d[1], d[2], d[7], d[3], d[4], d[5], d[6], d[8]
            );
            warn!("guard: last freeze: {n}");
            shared::set_freeze_note(&n);
        }
    }

    // ---- settings
    // The UI runs on the second core, and esp-storage refuses to write flash
    // while the other core runs (OtherCoreRunning: "Could not save" on the
    // settings page, and the 5 s hold did nothing). Park it for the write.
    // Kept once, in a static, and borrowed from here on: main holding it by
    // value (1.4 KB) plus a clone for the tasks put several copies in main's
    // frame, which with embassy_net::new's 8.6 KB frame on top overflowed
    // core 0's stack at boot (2026-12-01).
    let st: &'static Settings = mk_static!(Settings, shared::init(FlashStorage::new(peripherals.FLASH).multicore_auto_park()));
    // A fresh update: mark its first start, or go back to the old firmware
    // if its first start never got far (`esp_dial::ota`).
    esp_dial::ota::boot_check();

    // ---- display: framebuffer in PSRAM, QSPI on SPI2 with DMA
    // 80 MHz (the default is 40): the UberSDR screen moves ~0.5 MB of PSRAM a
    // frame, and at 40 MHz that alone took ~30 ms.
    let psram_cfg = esp_hal::psram::PsramConfig { ram_frequency: esp_hal::psram::SpiRamFreq::Freq80m, ..Default::default() };
    let psram = mk_static!(Psram, Psram::new(peripherals.PSRAM, psram_cfg));
    let (ptr, len) = psram.raw_parts();
    info!("PSRAM: {} KB", len / 1024);
    assert!(len >= FB_BYTES, "no PSRAM for the framebuffer");
    // SAFETY: the PSRAM region is ours alone (no PSRAM heap is registered).
    let fb_mem: &'static mut [u8] = unsafe { core::slice::from_raw_parts_mut(ptr, FB_BYTES) };
    let fb = Frame::new(fb_mem);
    // The UI's copy of the HA state (~6 KB) goes in PSRAM after the frame:
    // in DRAM it came off core 0's stack (see app_stack below).
    let ha_at = (ptr as usize + FB_BYTES).next_multiple_of(core::mem::align_of::<ha::HaState>());
    assert!(ha_at + core::mem::size_of::<ha::HaState>() <= ptr as usize + len);
    let ha_copy: &'static mut ha::HaState = unsafe {
        const EMPTY: ha::HaState = ha::HaState::new();
        let p = ha_at as *mut ha::HaState;
        p.write(EMPTY);
        &mut *p
    };

    // HA's own state after it (in DRAM its 7 KB came off core 0's stack).
    let ha2_at = (ha_at + core::mem::size_of::<ha::HaState>()).next_multiple_of(core::mem::align_of::<ha::HaState>());
    assert!(ha2_at + core::mem::size_of::<ha::HaState>() <= ptr as usize + len);
    ha::init(unsafe {
        const EMPTY: ha::HaState = ha::HaState::new();
        let p = ha2_at as *mut ha::HaState;
        p.write(EMPTY);
        &mut *p
    });

    // The UberSDR screen's spectrum, waterfall and scale (~260 KB), after it, and the rim table.
    let wf = {
        use dial_view::uber_view::{PIC_ROWS, W};
        let n = W * PIC_ROWS;
        let at = (ha2_at + core::mem::size_of::<ha::HaState>()).next_multiple_of(4);
        assert!(at + n * 2 <= ptr as usize + len);
        let all: &'static mut [u16] = unsafe { core::slice::from_raw_parts_mut(at as *mut u16, n) };
        // The rim's pixel table (~110 KB) after those.
        let rat = (at + n * 2).next_multiple_of(4);
        assert!(rat + dial_view::uber_view::RIM_WORDS * 4 <= ptr as usize + len);
        let rim: &'static mut [u32] = unsafe { core::slice::from_raw_parts_mut(rat as *mut u32, dial_view::uber_view::RIM_WORDS) };
        dial_view::uber_view::Waterfall::new(all, rim)
    };
    // The settings page workers' memory (~15 KB each), after the rim table:
    // in DRAM it took core 0's stack, which Bluetooth needed (2026-11-25).
    let mut http_mem = {
        use dial_view::uber_view::{PIC_ROWS, RIM_WORDS, W};
        let wf_end = (ha2_at + core::mem::size_of::<ha::HaState>()).next_multiple_of(4) + W * PIC_ROWS * 2;
        let sz = core::mem::size_of::<portal::HttpMem>();
        let at = (wf_end.next_multiple_of(4) + RIM_WORDS * 4).next_multiple_of(core::mem::align_of::<portal::HttpMem>());
        assert!(at + HTTP_WORKERS * sz <= ptr as usize + len);
        let mems: [&'static mut portal::HttpMem; HTTP_WORKERS] = core::array::from_fn(|i| unsafe {
            // SAFETY: PSRAM nobody else uses; all-zero is a valid HttpMem.
            let p = (at + i * sz) as *mut portal::HttpMem;
            p.write_bytes(0, 1);
            &mut *p
        });
        mems.into_iter()
    };
    // The audio ring and network buffers (~46 KB), after the settings workers.
    let audio_mem: &'static mut esp_dial::audio::AudioMem = {
        use dial_view::uber_view::{PIC_ROWS, RIM_WORDS, W};
        let wf_end = (ha2_at + core::mem::size_of::<ha::HaState>()).next_multiple_of(4) + W * PIC_ROWS * 2;
        let http_at = (wf_end.next_multiple_of(4) + RIM_WORDS * 4).next_multiple_of(core::mem::align_of::<portal::HttpMem>());
        let at = (http_at + HTTP_WORKERS * core::mem::size_of::<portal::HttpMem>())
            .next_multiple_of(core::mem::align_of::<esp_dial::audio::AudioMem>());
        assert!(at + core::mem::size_of::<esp_dial::audio::AudioMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses; all-zero is a valid AudioMem.
            let p = at as *mut esp_dial::audio::AudioMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };
    // HA's reply buffer and request body (11 KB), after the audio: in DRAM it came off core
    // 0's stack, which core 1's bigger stack needed (2026-11-25).
    let ha_buf: &'static mut [u8] = {
        let at = (audio_mem as *mut esp_dial::audio::AudioMem as usize + core::mem::size_of::<esp_dial::audio::AudioMem>()).next_multiple_of(4);
        assert!(at + ha::MEM_BYTES <= ptr as usize + len);
        // SAFETY: PSRAM nobody else uses.
        unsafe {
            core::ptr::write_bytes(at as *mut u8, 0, ha::MEM_BYTES);
            core::slice::from_raw_parts_mut(at as *mut u8, ha::MEM_BYTES)
        }
    };

    // Receiver mode's spectrum socket and its inflate state (~31 KB), after HA's.
    let recv_mem: &'static mut esp_dial::radio::receiver::RecvMem = {
        use esp_dial::radio::receiver::RecvMem;
        let at = (ha_buf.as_ptr() as usize + ha::MEM_BYTES).next_multiple_of(core::mem::align_of::<RecvMem>());
        assert!(at + core::mem::size_of::<RecvMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses. All-zero is a valid RecvMem:
            // byte buffers, and an inflate state of plain integers and
            // tables whose state enum's first variant (Start) is 0; the
            // receiver calls `init()` before every use. (Writing
            // `DecompressorOxide::new()` here put its 11 KB on the boot
            // stack: with later buffers that overflowed it, 2026-11-25.)
            let p = at as *mut RecvMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };

    // The mic test's 3 s recording (96 KB), after the receiver's buffers.
    let mic_mem: &'static mut esp_dial::mic::MicMem = {
        use esp_dial::mic::MicMem;
        let at = (recv_mem as *mut esp_dial::radio::receiver::RecvMem as usize
            + core::mem::size_of::<esp_dial::radio::receiver::RecvMem>())
        .next_multiple_of(core::mem::align_of::<MicMem>());
        assert!(at + core::mem::size_of::<MicMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses; all-zero is a valid MicMem.
            let p = at as *mut MicMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };

    // Flex TRX: the UDP socket for the radio's audio (20 KB), after the mic's.
    let flex_mem: &'static mut radio::flexaudio::FlexMem = {
        use radio::flexaudio::FlexMem;
        let at = (mic_mem as *mut esp_dial::mic::MicMem as usize + core::mem::size_of::<esp_dial::mic::MicMem>())
            .next_multiple_of(core::mem::align_of::<FlexMem>());
        assert!(at + core::mem::size_of::<FlexMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses; all-zero is a valid FlexMem.
            let p = at as *mut FlexMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };

    // The Flex link's receive buffer and status line (8 KB), after those.
    let link_mem: &'static mut radio::flex::LinkMem = {
        use radio::flex::LinkMem;
        let at = (flex_mem as *mut radio::flexaudio::FlexMem as usize + core::mem::size_of::<radio::flexaudio::FlexMem>())
            .next_multiple_of(core::mem::align_of::<LinkMem>());
        assert!(at + core::mem::size_of::<LinkMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses. All-zero is a valid LinkMem: an
            // empty heapless String is length 0 over uninitialised bytes.
            // (Writing `String::new()` here put 4 KB on the boot stack and
            // overflowed it, 2026-11-25.)
            let p = at as *mut LinkMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };

    // The public receiver list and its fetch buffers (~60 KB), after those.
    let inst_mem: &'static mut radio::instances::InstMem = {
        use radio::instances::InstMem;
        let at = (link_mem as *mut radio::flex::LinkMem as usize + core::mem::size_of::<radio::flex::LinkMem>())
            .next_multiple_of(core::mem::align_of::<InstMem>());
        assert!(at + core::mem::size_of::<InstMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses. All-zero is a valid InstMem: an
            // empty heapless Vec is length 0 over uninitialised entries.
            let p = at as *mut InstMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };

    // The WireGuard tunnel's packet queues and UDP buffers (~46 KB), after those.
    let wg_mem: &'static mut esp_dial::wg::WgMem = {
        use esp_dial::wg::WgMem;
        let at = (inst_mem as *mut radio::instances::InstMem as usize + core::mem::size_of::<radio::instances::InstMem>())
            .next_multiple_of(core::mem::align_of::<WgMem>());
        assert!(at + core::mem::size_of::<WgMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses. All-zero is valid for its byte
            // buffers; `wg::run` writes the packet metadata before use.
            let p = at as *mut WgMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };

    // The SmartLink radio list's buffers (~50 KB), after the tunnel's
    // buffers and its socket tables (placed below, when the VPN is set up).
    let sl_mem: &'static mut esp_dial::smartlink::SlMem = {
        use esp_dial::smartlink::SlMem;
        let res_at = (wg_mem as *mut esp_dial::wg::WgMem as usize + core::mem::size_of::<esp_dial::wg::WgMem>())
            .next_multiple_of(core::mem::align_of::<embassy_net::StackResources<4>>());
        let at = (res_at + core::mem::size_of::<embassy_net::StackResources<4>>()).next_multiple_of(core::mem::align_of::<SlMem>());
        assert!(at + core::mem::size_of::<SlMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses; all-zero is a valid SlMem.
            let p = at as *mut SlMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };

    // The firmware download's buffers (~45 KB), after the SmartLink ones.
    let ota_mem: &'static mut esp_dial::ota::OtaMem = {
        use esp_dial::ota::OtaMem;
        let at = (sl_mem as *mut esp_dial::smartlink::SlMem as usize + core::mem::size_of::<esp_dial::smartlink::SlMem>())
            .next_multiple_of(core::mem::align_of::<OtaMem>());
        assert!(at + core::mem::size_of::<OtaMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses; all-zero is a valid OtaMem
            // (byte buffers only).
            let p = at as *mut OtaMem;
            p.write_bytes(0, 1);
            &mut *p
        }
    };

    // The Radio menu's Flex settings (~300 B), after the download's: in DRAM
    // they came off core 0's stack (2026-12-02).
    {
        use radio::rig::Rig;
        let at = (ota_mem as *mut esp_dial::ota::OtaMem as usize + core::mem::size_of::<esp_dial::ota::OtaMem>())
            .next_multiple_of(core::mem::align_of::<Rig>());
        assert!(at + core::mem::size_of::<Rig>() <= ptr as usize + len);
        radio::rig::init(unsafe {
            // SAFETY: PSRAM nobody else uses.
            let p = at as *mut Rig;
            p.write(Rig::new());
            &mut *p
        });
    }

    // The music player's decoder, buffers, two track lists and card driver
    // (~110 KB), after the Radio settings.
    let (media_mem, media_list, card_mem) = {
        use esp_dial::media::{CardMem, MediaMem, TrackList};
        let rig_end = (ota_mem as *mut esp_dial::ota::OtaMem as usize + core::mem::size_of::<esp_dial::ota::OtaMem>())
            .next_multiple_of(core::mem::align_of::<radio::rig::Rig>())
            + core::mem::size_of::<radio::rig::Rig>();
        let at = rig_end.next_multiple_of(core::mem::align_of::<MediaMem>());
        let lat = (at + core::mem::size_of::<MediaMem>()).next_multiple_of(core::mem::align_of::<TrackList>());
        let cat = (lat + core::mem::size_of::<TrackList>()).next_multiple_of(core::mem::align_of::<CardMem>());
        assert!(cat + core::mem::size_of::<CardMem>() <= ptr as usize + len);
        unsafe {
            // SAFETY: PSRAM nobody else uses, written with valid values
            // (copied from flash: built here they would not fit the stack).
            let p = at as *mut MediaMem;
            p.write(MediaMem::NEW);
            let l = lat as *mut TrackList;
            l.write(TrackList::new());
            let c = cat as *mut CardMem;
            c.write(CardMem::NEW);
            (&mut *p, &mut *l, &mut *c)
        }
    };

    let dma_rx = dma_rx_buffer!(32).unwrap();
    let dma_tx = dma_tx_buffer!(DMA_CHUNK).unwrap();
    let spi = Spi::new(
        peripherals.SPI2,
        SpiConfig::default().with_frequency(Rate::from_mhz(80)).with_mode(SpiMode::_0),
    )
    .unwrap()
    .with_sck(peripherals.GPIO11)
    .with_cs(peripherals.GPIO12)
    .with_sio0(peripherals.GPIO13)
    .with_sio1(peripherals.GPIO14)
    .with_sio2(peripherals.GPIO15)
    .with_sio3(peripherals.GPIO16)
    .with_dma(peripherals.DMA_CH0)
    .with_buffers(dma_rx, dma_tx);
    let lcd_rst = Output::new(peripherals.GPIO17, Level::High, OutputConfig::default());
    // Backlight PWM for the Brightness setting and the screen saver.
    let ledc = mk_static!(esp_hal::ledc::Ledc<'static>, esp_hal::ledc::Ledc::new(peripherals.LEDC));
    ledc.set_global_slow_clock(esp_hal::ledc::LSGlobalClkSource::APBClk);
    let bl_timer = mk_static!(
        esp_hal::ledc::timer::Timer<'static, esp_hal::ledc::LowSpeed>,
        ledc.timer::<esp_hal::ledc::LowSpeed>(esp_hal::ledc::timer::Number::Timer0)
    );
    {
        use esp_hal::ledc::timer::TimerIFace;
        bl_timer
            .configure(esp_hal::ledc::timer::config::Config {
                duty: esp_hal::ledc::timer::config::Duty::Duty10Bit,
                clock_source: esp_hal::ledc::timer::LSClockSource::APBClk,
                frequency: Rate::from_khz(20),
            })
            .unwrap();
    }
    let mut lcd_bl = ledc.channel(esp_hal::ledc::channel::Number::Channel0, peripherals.GPIO21);
    {
        use esp_hal::ledc::channel::ChannelIFace;
        lcd_bl
            .configure(esp_hal::ledc::channel::config::Config {
                timer: bl_timer,
                duty_pct: 0,
                drive_mode: esp_hal::gpio::DriveMode::PushPull,
            })
            .unwrap();
    }
    let mut panel = Panel::new(spi, lcd_rst, esp_dial::display::Backlight(lcd_bl));
    panel.init();

    // ---- touch + haptic I2C (CST816 0x15, DRV2605 0x5A)
    let mut i2c = I2c::new(peripherals.I2C0, I2cConfig::default().with_frequency(Rate::from_khz(400)))
        .unwrap()
        .with_sda(peripherals.GPIO9)
        .with_scl(peripherals.GPIO10)
        .into_async();
    let mut tp_rst = Output::new(peripherals.GPIO8, Level::High, OutputConfig::default());
    let tp_int = Input::new(peripherals.GPIO7, InputConfig::default().with_pull(Pull::Up));
    hw::touch_reset(&mut tp_rst).await;

    // Setup mode: never configured, or asked for by a 5 s hold on the screen
    // (which sets force_setup and restarts). A hold *at power-on* is also
    // checked, but is unreliable: the touch chip calibrates a finger that is
    // already down at reset into its baseline.
    let setup = !st.is_configured()
        || st.force_setup
        || hw::touch_held(&mut i2c, Duration::from_millis(1500)).await;
    // The flag is cleared by the save task once setup mode is up, NOT here:
    // a flash save from this deep in main overflowed core 0's stack (the
    // save's 2 KB buffers plus the flash driver's 4 KB sector copy), the
    // dial crashed AFTER the cleared copy was written, and came back in
    // normal mode: the 5 s hold never reached setup mode (2026-11-26).
    let clear_setup = st.force_setup;

    // ---- knob (external 10k pull-ups)
    let knob_cw = Input::new(peripherals.GPIO1, InputConfig::default());
    let knob_ccw = Input::new(peripherals.GPIO2, InputConfig::default());

    // ---- Battery: GPIO6 via a 1/2 divider, ADC1 with curve calibration
    let mut adc_cfg = AdcConfig::new();
    let bat_pin = adc_cfg.enable_pin_with_cal::<_, AdcCalCurve<_>>(peripherals.GPIO6, Attenuation::_11dB);
    let adc = Adc::new(peripherals.ADC1, adc_cfg);

    // ---- LED ring: WS2812 x13 on GPIO0 (also the BOOT strap; fine after reset)
    let rmt = Rmt::new(peripherals.RMT, Rate::from_mhz(80)).unwrap();
    let leds = RmtSmartLeds::<{ buffer_size::<RGB8>(hw::RING_LEDS) }, _, RGB8, color_order::Grb>::new(
        WS2812_TIMING,
        rmt.channel0,
        peripherals.GPIO0,
        Rate::from_mhz(80),
    )
    .unwrap();

    // ---- Wi-Fi
    // Bigger frame queues than the driver's 5 in / 3 out: the Flex's audio
    // (187 packets a second, in bursts) overflowed them, which lost a
    // quarter of the audio, delayed the radio's status lines by seconds and
    // let hardly any transmit audio out (Flex TRX, 2026-11-25).
    let wifi_cfg = esp_radio::wifi::ControllerConfig::default().with_rx_queue_size(32).with_tx_queue_size(16);
    let mut controller = WifiController::new(peripherals.WIFI, wifi_cfg).expect("wifi init");
    let rng = esp_hal::rng::Rng::new();
    let seed = (rng.random() as u64) << 32 | rng.random() as u64;
    let resources = mk_static!(StackResources<18>, StackResources::new());

    if setup {
        let ssid = esp_dial::name::ap_ssid();
        info!("setup mode: AP {}", ssid);
        let ap = AccessPointConfig::default()
            .with_ssid(ssid.as_str().try_into().unwrap())
            .with_authentication(AuthenticationMethodConfig::Wpa2Personal(portal::AP_PASS.try_into().unwrap()));
        // Access point plus an idle station, so setup mode can scan for
        // the list on its page; plain access point if the radio refuses.
        if let Err(e) = controller.set_config(&WifiConfig::AccessPointStation(StationConfig::default(), ap.clone())) {
            warn!("setup: AP+station refused ({e:?}), AP only: no network list");
            controller.set_config(&WifiConfig::AccessPoint(ap)).expect("ap config");
        }
        let net = embassy_net::Config::ipv4_static(StaticConfigV4 {
            address: Ipv4Cidr::new(portal::AP_IP, 24),
            gateway: Some(portal::AP_IP),
            dns_servers: Default::default(),
        });
        let (stack, runner) = embassy_net::new(Interface::access_point(), net, resources, seed);
        shared::set_ip(portal::AP_IP_STR);
        spawner.spawn(net_task(runner).unwrap());
        spawner.spawn(ap_keep(controller).unwrap());
        spawner.spawn(dhcp_task(stack).unwrap());
        spawner.spawn(dns_task(stack).unwrap());
        for b in http_mem.by_ref() {
            spawner.spawn(http_task(stack, true, b).unwrap());
        }
        // Clear the 5 s hold's flag (from the save task's shallow stack),
        // so the restart after setup goes back to normal.
        spawner.spawn(save_task().unwrap());
        // New firmware that comes up in setup mode is working too.
        spawner.spawn(ota_confirm_task().unwrap());
        if clear_setup {
            let mut cleared = shared::settings();
            cleared.force_setup = false;
            shared::save_soon(cleared, false);
        }
        ui::setup_screen(panel, fb).await;
    }

    // The station; `wifi_task` picks which remembered network to join.
    if let Err(e) = controller.set_config(&WifiConfig::Station(station(st.net(0)))) {
        warn!("wifi config: {e:?}");
    }
    // A DHCP hostname, so the router lists the dial by name (UniFi had
    // guessed "Apple laptop" for it, 2026-12-01).
    let mut dhcp = embassy_net::DhcpConfig::default();
    let mut host = heapless::String::new();
    let _ = host.push_str(&esp_dial::name::host());
    dhcp.hostname = Some(host);
    let (stack, runner) = embassy_net::new(Interface::station(), embassy_net::Config::dhcpv4(dhcp), resources, seed);

    spawner.spawn(net_task(runner).unwrap());
    spawner.spawn(wifi_task(controller).unwrap());
    spawner.spawn(ip_task(stack).unwrap());
    for b in http_mem.by_ref() {
        spawner.spawn(http_task(stack, false, b).unwrap());
    }
    // One copy of the settings for the radio and HA tasks: each took
    // three copies by value (task argument, run's argument, its future),
    // so every byte of settings cost six off core 0's stack (2026-11-27).
    let st_boot: &'static Settings = st;
    spawner.spawn(radio_task(stack, st_boot, link_mem).unwrap());
    // The site build has no HA page.
    if !esp_dial::SITE {
        spawner.spawn(ha_task(stack, st_boot, ha_buf).unwrap());
    }
    spawner.spawn(lp700_task(stack).unwrap());
    spawner.spawn(spe_task(stack).unwrap());
    // UberSDR's web page over the USB port (the log shares it, framed).
    let usb = esp_hal::usb::usb_serial_jtag::UsbSerialJtag::new(peripherals.USB_DEVICE).into_async();
    spawner.spawn(uber_task(usb.split().0).unwrap());
    // The same page over Bluetooth LE (Wi-Fi and BLE share the radio: coex).
    spawner.spawn(ble_task(peripherals.BT).unwrap());
    // UberSDR audio on the dial's speaker (PCM5100A on I2S0) while the page is connected.
    spawner.spawn(audio_net_task(stack, audio_mem).unwrap());
    // Receiver mode: the dial as its own UberSDR client (spectrum + state).
    spawner.spawn(receiver_task(stack, recv_mem).unwrap());
    spawner.spawn(instances_task(stack, inst_mem).unwrap());
    spawner.spawn(smartlink_task(stack, sl_mem).unwrap());
    spawner.spawn(ota_task(stack, ota_mem).unwrap());
    spawner.spawn(ota_confirm_task().unwrap());
    // The WireGuard tunnel: a second network stack whose interface is the
    // tunnel (`wg::TunDev`), at the dial's tunnel address. Idle unless the
    // Flex link needs it (setting wg_mode).
    {
        use embassy_net::{Config, Ipv4Address, StaticConfigV4};
        let addr = esp_dial::wg::address(st).unwrap_or(Ipv4Address::new(192, 168, 4, 254));
        let o = addr.octets();
        let cfg = Config::ipv4_static(StaticConfigV4 {
            address: Ipv4Cidr::new(addr, 24),
            gateway: Some(Ipv4Address::new(o[0], o[1], o[2], 1)),
            dns_servers: Default::default(),
        });
        // Its socket tables (3 KB) in PSRAM, after the tunnel's buffers: in
        // .bss they came off core 0's stack (2026-11-26).
        let res: &'static mut StackResources<4> = {
            let at = (wg_mem as *mut esp_dial::wg::WgMem as usize + core::mem::size_of::<esp_dial::wg::WgMem>())
                .next_multiple_of(core::mem::align_of::<StackResources<4>>());
            assert!(at + core::mem::size_of::<StackResources<4>>() <= ptr as usize + len);
            // SAFETY: PSRAM nobody else uses, written with a valid value.
            unsafe {
                let p = at as *mut StackResources<4>;
                p.write(StackResources::new());
                &mut *p
            }
        };
        let (tun, tun_runner) = embassy_net::new(esp_dial::wg::TunDev, cfg, res, seed ^ 0x5a5a_5a5a);
        esp_dial::wg::set_stack(tun);
        spawner.spawn(tun_net_task(tun_runner).unwrap());
        spawner.spawn(wg_task(stack, wg_mem).unwrap());
    }
    // The speaker's player runs on its own executor at interrupt priority,
    // so it refills the DMA buffer even while the main executor is busy:
    // decrypting one 16 KB TLS record (UberSDR through its tunnel sends the
    // audio that way, one a second) holds core 0 for ~40 ms, and the DMA
    // buffer ran dry at every one (2026-11-26). The player only touches the
    // audio ring (atomics) and the I2S.
    let audio_exec = mk_static!(
        esp_rtos::embassy::InterruptExecutor<2>,
        esp_rtos::embassy::InterruptExecutor::new(peripherals.FROM_CPU_INTR2)
    );
    let audio_spawner = audio_exec.start(esp_hal::interrupt::Priority::Priority3);
    audio_spawner.spawn(
        audio_play_task(
            peripherals.I2S1,
            peripherals.DMA_CH1,
            peripherals.GPIO3,
            peripherals.GPIO45,
            peripherals.GPIO42,
            peripherals.GPIO46,
        )
        .unwrap(),
    );
    // Flex TRX: the radio's audio (UDP) on the speaker.
    spawner.spawn(flex_audio_task(stack, flex_mem).unwrap());
    // The PDM microphone on I2S0 (only the mic test uses it so far).
    spawner.spawn(mic_task(peripherals.I2S0, peripherals.DMA_CH2, peripherals.GPIO5, peripherals.GPIO4, mic_mem).unwrap());
    spawner.spawn(knob_task(knob_cw, knob_ccw, peripherals.LPWR).unwrap());
    // The music player: the microSD card in SPI mode on SPI3 (CLK 39, CMD =
    // MOSI 38, D0 = MISO 40, D3 = CS 47). D1 and D2 are not used in SPI
    // mode: held up so the card doesn't see them float.
    {
        let up = InputConfig::default().with_pull(Pull::Up);
        core::mem::forget(Input::new(peripherals.GPIO41, up));
        core::mem::forget(Input::new(peripherals.GPIO48, up));
        let cs = Output::new(peripherals.GPIO47, Level::High, OutputConfig::default());
        match Spi::new(peripherals.SPI3, SpiConfig::default().with_frequency(Rate::from_khz(400)).with_mode(SpiMode::_0)) {
            Ok(spi) => {
                let spi = spi.with_sck(peripherals.GPIO39).with_mosi(peripherals.GPIO38).with_miso(peripherals.GPIO40);
                spawner.spawn(media_task(spi, cs, media_mem, media_list, card_mem).unwrap());
            }
            Err(e) => warn!("media: SPI3: {e:?}"),
        }
    }
    // The guard. The dial froze four times on 2026-11-26: the scheduler's
    // timer (TIMG0) stops firing, so nothing that waits on time runs again,
    // while interrupts still work (read with a debugger; the cause is not
    // found, see HANDOVER). TIMG1's timer ticks once a second on its own
    // interrupt and watches `lag_task`'s heartbeat: stale for 2 s (and
    // again at 4 s) it re-arms the scheduler's timer (`esp_rtos::
    // rearm_alarm`), stale for 8 s it restarts the chip. Not in setup mode.
    {
        let mut t = esp_hal::timer::PeriodicTimer::new(TimerGroup::new(peripherals.TIMG1).timer0);
        t.set_interrupt_handler(guard_tick);
        let started = t.start(esp_hal::time::Duration::from_secs(1));
        t.listen();
        critical_section::with(|cs| GUARD.borrow_ref_mut(cs).replace(t));
        info!("guard: {started:?}");
    }
    spawner.spawn(lag_task().unwrap());
    spawner.spawn(save_task().unwrap());
    spawner.spawn(i2c_task(i2c, tp_int, st.haptic).unwrap());
    spawner.spawn(led_task(leds).unwrap());
    spawner.spawn(battery_task(adc, bat_pin).unwrap());

    // The screen gets the second core to itself: a frame takes ~40 ms of
    // drawing and blocking SPI, which on this core delayed the knob, Wi-Fi
    // and the radio link (the dial felt sluggish and dropped detents).
    let led_ring = st.led_ring;
    // 20 KB: the UI keeps its HA copy in its own task, not on the stack. Every
    // KB here comes off core 0's stack (what .bss leaves over): at 24 KB with
    // the bigger HA state, core 0 had 8 KB left and hung at boot. 16 KB
    // overflowed drawing the UberSDR screen once the menu was in (2026-11-25).
    // 20 KB overflowed (and silently froze the dial) as the Flex panadapter
    // started over SmartLink; 24 KB since HA's state went to PSRAM
    // (2026-12-01).
    let app_stack = mk_static!(CoreStack<24576>, CoreStack::new());
    esp_rtos::start_second_core(peripherals.CPU_CTRL, peripherals.FROM_CPU_INTR1, app_stack, move || {
        let exec = mk_static!(esp_rtos::embassy::Executor, esp_rtos::embassy::Executor::new());
        exec.run(|sp| sp.spawn(ui_task(panel, fb, led_ring, ha_copy, wf).unwrap()));
    });
    loop {
        Timer::after(Duration::from_secs(3600)).await;
    }
}

#[embassy_executor::task]
async fn ui_task(panel: Panel, fb: Frame, led_ring: bool, ha: &'static mut ha::HaState, wf: dial_view::uber_view::Waterfall<'static>) {
    ui::Ui::new(led_ring, ha, wf).with_settings().run(panel, fb).await
}

#[embassy_executor::task]
async fn battery_task(adc: Adc<'static, esp_hal::peripherals::ADC1<'static>, esp_hal::Blocking>, pin: battery::Pin) {
    battery::task(adc, pin).await
}

type Leds = RmtSmartLeds<'static, { buffer_size::<RGB8>(hw::RING_LEDS) }, esp_hal::Blocking, RGB8, color_order::Grb>;

#[embassy_executor::task]
async fn led_task(mut leds: Leds) {
    // Start-up sweep: each LED in turn, so a dead ring is obvious at a glance.
    for i in 0..hw::RING_LEDS {
        let mut f = [RGB8::default(); hw::RING_LEDS];
        f[i] = RGB8::new(200, 200, 200);
        if let Err(e) = leds.write(f) {
            warn!("led ring: {e:?}");
        }
        embassy_time::Timer::after_millis(60).await;
    }
    let _ = leds.write([RGB8::default(); hw::RING_LEDS]);
    info!("led ring: start-up sweep done");
    loop {
        let frame = hw::RING.wait().await;
        if let Err(e) = leds.write(frame) {
            warn!("led ring: {e:?}");
        }
    }
}

static SCANNED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

/// The strongest access point heard for each network name in the last scan:
/// name, dBm, BSSID, channel. The join names it outright: with only the name
/// the driver joined a -90 dBm AP on channel 3 with a -63 dBm one on channel
/// 7 in the same scan, several times on 2026-12-01.
type BestAp = (heapless::String<32>, i8, [u8; 6], u8);
static BEST_AP: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<heapless::Vec<BestAp, 8>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(heapless::Vec::new()));

/// Scan every channel: the log gets each access point, the setup page's
/// list each network name with its best signal.
async fn scan_nets(controller: &mut WifiController<'static>, log: bool) {
    match controller.scan_async(&esp_radio::wifi::scan::ScanConfig::default().with_max(24)).await {
        Ok(aps) => {
            shared::nets_clear();
            BEST_AP.lock(|b| b.borrow_mut().clear());
            for a in aps {
                BEST_AP.lock(|b| {
                    let mut b = b.borrow_mut();
                    match b.iter_mut().find(|e| e.0.as_str() == a.ssid.as_str()) {
                        Some(e) if e.1 >= a.signal_strength => {}
                        Some(e) => (e.1, e.2, e.3) = (a.signal_strength, a.bssid, a.channel),
                        None => {
                            let mut name: heapless::String<32> = heapless::String::new();
                            let _ = name.push_str(&a.ssid.as_str()[..a.ssid.as_str().len().min(32)]);
                            let _ = b.push((name, a.signal_strength, a.bssid, a.channel));
                        }
                    }
                });
                if log {
                    info!("wifi: hears {:02x?} ch {} {} dBm {}", a.bssid, a.channel, a.signal_strength, a.ssid.as_str());
                }
                shared::net_seen(a.ssid.as_str(), a.signal_strength);
            }
        }
        Err(e) => warn!("wifi: scan: {e:?}"),
    }
    shared::SCAN_DONE.signal(());
}

/// The station's config for one remembered network. It scans every channel
/// and joins the strongest AP with that name: the default fast scan took the
/// first one heard, on 2026-11-25 a far AP at -89 dBm, and HA, the rotator
/// GO and the meter feeds kept failing while the dial felt sluggish.
fn station((ssid, pass): (&str, &str)) -> StationConfig {
    StationConfig::default()
        .with_scan_method(ScanMethod::AllChannels)
        .with_ssid(ssid.try_into().unwrap_or_default())
        .with_authentication(if pass.is_empty() {
            AuthenticationMethodConfig::Open
        } else {
            AuthenticationMethodConfig::Wpa2Personal(pass.try_into().unwrap_or_default())
        })
}

/// The remembered networks in the order to try them: the one chosen on the
/// dial (if any), then those heard in the last scan, strongest first, then
/// the rest (a hidden one is never heard).
fn join_order() -> heapless::Vec<u8, { esp_dial::settings::NETS }> {
    let st = shared::settings();
    let heard = shared::nets();
    let mut order: heapless::Vec<u8, { esp_dial::settings::NETS }> = heapless::Vec::new();
    if let Some(i) = (0..esp_dial::settings::NETS).find(|&i| !st.wifi_pick.is_empty() && st.net(i).0 == st.wifi_pick.as_str()) {
        let _ = order.push(i as u8);
    }
    for (name, _) in heard.iter() {
        if let Some(i) = (0..esp_dial::settings::NETS).find(|&i| st.net(i).0 == name.as_str())
            && !order.contains(&(i as u8))
        {
            let _ = order.push(i as u8);
        }
    }
    for i in 0..esp_dial::settings::NETS {
        if !st.net(i).0.is_empty() && !order.contains(&(i as u8)) {
            let _ = order.push(i as u8);
        }
    }
    order
}

/// Set the station to the remembered network for try number `tries`.
fn pick_net(controller: &mut WifiController<'static>, tries: usize) {
    let st = shared::settings();
    let order = join_order();
    let Some(&i) = order.get(tries % order.len().max(1)) else { return };
    let net = st.net(i as usize);
    shared::set_wifi_now(net.0);
    // The strongest AP with this name in three rounds through the networks
    // out of four; the fourth leaves the choice to the driver, in case that
    // AP refuses us (it did, with "AuthenticationExpired", on 2026-12-01).
    // The driver's own choice was often the -90 dBm AP on channel 3, which
    // gave no address.
    let round = tries / order.len().max(1);
    let best = BEST_AP.lock(|b| b.borrow().iter().find(|e| e.0.as_str() == net.0).map(|e| (e.1, e.2, e.3)));
    let mut cfg = station(net);
    match best {
        Some((d, bssid, ch)) if round % 4 != 3 => {
            info!("wifi: joining {} at {:02x?} ch {ch} ({d} dBm)", net.0, bssid);
            cfg = cfg.with_bssid(bssid).with_channel(ch);
        }
        Some((d, ..)) => info!("wifi: joining {} ({d} dBm, any AP)", net.0),
        None => info!("wifi: joining {} (not heard)", net.0),
    }
    if let Err(e) = controller.set_config(&WifiConfig::Station(cfg)) {
        warn!("wifi config: {e:?}");
    }
}

/// The radio link was up when Wi-Fi went: a session that lives through the
/// drop (the Flex link through the VPN does: its tunnel just carries on
/// over the new network) is marked up again when an address comes back.
/// Without this the screen said "No Wi-Fi" with the audio playing, after
/// the hotspot went and the dial joined home Wi-Fi (2026-11-27).
static LINK_HELD: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn wifi_lost() {
    radio::update(|s| {
        if s.link == radio::Link::Up {
            LINK_HELD.store(true, core::sync::atomic::Ordering::Relaxed);
        }
        s.link = radio::Link::NoWifi;
    });
}

/// Keep the station connected to the best remembered network; reconnect
/// after drops. Each try starts with a scan and goes to the strongest
/// network heard, at its strongest AP; the next try to the next one.
#[embassy_executor::task]
async fn wifi_task(mut controller: WifiController<'static>) {
    let mut tries: usize = 0;
    loop {
        radio::update(|s| {
            if s.link == radio::Link::Up {
                LINK_HELD.store(true, core::sync::atomic::Ordering::Relaxed);
                s.link = radio::Link::NoWifi;
            }
        });
        // Nothing of the settings is held across an await: this task's
        // state comes off core 0's stack.
        shared::set_wifi_now(shared::settings().net(0).0);
        // Scan before every join, even with one network remembered: the
        // join then names the strongest AP with that name (BEST_AP).
        if shared::settings().nets().count() > 0 {
            scan_nets(&mut controller, !SCANNED.swap(true, core::sync::atomic::Ordering::Relaxed)).await;
            pick_net(&mut controller, tries);
        }
        match controller.connect_async().await {
            Ok(c) => {
                info!("wifi: connected to {:02x?} ch {}", c.bssid, c.channel);
                let joined = embassy_time::Instant::now();
                // No modem sleep: asleep between beacons the dial could send
                // only ~20 packets a second (Flex TRX's mic audio needs 188).
                let ps = controller.set_power_saving(esp_radio::wifi::PowerSaveMode::None);
                info!("wifi: power saving off: {ps:?}");
                // What the dial hears, once, for the log: its antenna is weak (about
                // 20 dB below the Mac beside it, 2026-11-26).
                if !SCANNED.swap(true, core::sync::atomic::Ordering::Relaxed) {
                    scan_nets(&mut controller, true).await;
                }
                // The signal, every 2 s, for the transmit log line.
                let gone = loop {
                    use embassy_futures::select::{Either4, select4};
                    match select4(controller.wait_for_disconnect_async(), Timer::after(Duration::from_secs(2)), shared::SCAN.wait(), shared::WIFI_REJOIN.wait()).await {
                        Either4::First(d) => break d,
                        // The dial menu chose a network: join again.
                        Either4::Fourth(()) => {
                            info!("wifi: menu chose a network, joining again");
                            tries = 0;
                            break controller.disconnect_async().await;
                        }
                        Either4::Second(()) => {
                            // Joined but no address: a far AP (the channel 3
                            // one at -90 dBm) kept the dial there for good,
                            // 2026-12-01. Leave it and count a failed try.
                            if shared::ip().is_empty() {
                                if joined.elapsed() > Duration::from_secs(20) {
                                    warn!("wifi: no IP in 20 s from {:02x?}, joining again", c.bssid);
                                    tries += 1;
                                    break controller.disconnect_async().await;
                                }
                            } else {
                                tries = 0;
                            }
                            if let Ok(r) = controller.rssi()
                                && esp_dial::radio::flexaudio::RSSI.swap(r, core::sync::atomic::Ordering::Relaxed) != r
                            {
                                // The screens show it.
                                esp_dial::radio::CHANGED.signal(());
                            }
                        }
                        // The setup page's "Scan again".
                        Either4::Third(()) => scan_nets(&mut controller, true).await,
                    }
                };
                match gone {
                    Ok(d) => warn!("wifi: disconnected from {:02x?}: {:?}, rssi {}", d.bssid, d.reason, d.rssi),
                    Err(e) => warn!("wifi: disconnected: {e:?}"),
                }
                esp_dial::radio::flexaudio::RSSI.store(0, core::sync::atomic::Ordering::Relaxed);
                wifi_lost();
            }
            Err(e) => {
                warn!("wifi: connect failed: {e:?}");
                tries += 1;
                wifi_lost();
                Timer::after(Duration::from_secs(5)).await;
            }
        }
    }
}

/// Holds the AP controller for setup mode (dropping it would stop the AP).
#[embassy_executor::task]
async fn lp700_task(stack: Stack<'static>) {
    esp_dial::meters::run_lp700(stack).await
}

#[embassy_executor::task]
async fn uber_task(rx: esp_hal::usb::usb_serial_jtag::UsbSerialJtagRx<'static, esp_hal::Async>) {
    esp_dial::radio::uber::run(rx).await
}

#[embassy_executor::task]
async fn ble_task(bt: esp_hal::peripherals::BT<'static>) {
    esp_dial::radio::ble::run(bt).await
}

#[embassy_executor::task]
async fn receiver_task(stack: Stack<'static>, mem: &'static mut esp_dial::radio::receiver::RecvMem) {
    esp_dial::radio::receiver::run(stack, mem).await
}

#[embassy_executor::task]
async fn tun_net_task(mut runner: Runner<'static, esp_dial::wg::TunDev>) {
    runner.run().await
}

#[embassy_executor::task]
async fn wg_task(stack: Stack<'static>, mem: &'static mut esp_dial::wg::WgMem) {
    esp_dial::wg::run(stack, mem).await
}


#[embassy_executor::task]
async fn instances_task(stack: Stack<'static>, mem: &'static mut esp_dial::radio::instances::InstMem) {
    esp_dial::radio::instances::run(stack, mem).await
}

#[embassy_executor::task]
async fn ota_task(stack: Stack<'static>, mem: &'static mut esp_dial::ota::OtaMem) {
    esp_dial::ota::run(stack, mem).await
}

#[embassy_executor::task]
async fn ota_confirm_task() {
    esp_dial::ota::confirm_task().await
}

#[embassy_executor::task]
async fn smartlink_task(stack: Stack<'static>, mem: &'static mut esp_dial::smartlink::SlMem) {
    esp_dial::smartlink::list_task(stack, mem).await
}

#[embassy_executor::task]
async fn audio_net_task(stack: Stack<'static>, mem: &'static mut esp_dial::audio::AudioMem) {
    esp_dial::audio::run(stack, mem).await
}

#[embassy_executor::task]
async fn audio_play_task(
    i2s: esp_hal::peripherals::I2S1<'static>,
    dma: esp_hal::peripherals::DMA_CH1<'static>,
    bck: esp_hal::peripherals::GPIO3<'static>,
    ws: esp_hal::peripherals::GPIO45<'static>,
    dout: esp_hal::peripherals::GPIO42<'static>,
    mute: esp_hal::peripherals::GPIO46<'static>,
) {
    esp_dial::audio::play(i2s, dma, bck, ws, dout, mute).await
}

#[embassy_executor::task]
async fn media_task(
    spi: Spi<'static, esp_hal::Blocking>,
    cs: Output<'static>,
    mem: &'static mut esp_dial::media::MediaMem,
    list: &'static mut esp_dial::media::TrackList,
    card: &'static mut esp_dial::media::CardMem,
) {
    esp_dial::media::run(spi, cs, mem, list, card).await
}

#[embassy_executor::task]
async fn flex_audio_task(stack: Stack<'static>, mem: &'static mut radio::flexaudio::FlexMem) {
    radio::flexaudio::run(stack, mem).await
}

#[embassy_executor::task]
async fn mic_task(
    i2s: esp_hal::peripherals::I2S0<'static>,
    dma: esp_hal::peripherals::DMA_CH2<'static>,
    clk: esp_hal::peripherals::GPIO5<'static>,
    din: esp_hal::peripherals::GPIO4<'static>,
    mem: &'static mut esp_dial::mic::MicMem,
) {
    esp_dial::mic::run(i2s, dma, clk, din, mem).await
}

/// How late core 0's tasks run: a 5 ms timer's worst lateness per 10 s.
#[embassy_executor::task]
async fn save_task() {
    shared::save_task().await
}

/// The guard's timer, its view of `lag_task`'s heartbeat and the seconds the
/// heartbeat has stood still (the re-arm count is `shared::GUARD_REARMS`).
static GUARD: critical_section::Mutex<core::cell::RefCell<Option<esp_hal::timer::PeriodicTimer<'static, esp_hal::Blocking>>>> =
    critical_section::Mutex::new(core::cell::RefCell::new(None));
static BEAT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static BEAT_SEEN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static STALE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// What the guard saw at the last freeze, kept over the restart it causes:
/// [magic, freezes, time moved in that second (1/0), SYSTIMER CONF,
/// PERIP_CLK_EN0, TIMG0 T0CONFIG, TIMG0 alarm low, time moved between the
/// 2nd and 4th second (1/0), repair tried (1/0), spare...].
#[esp_hal::ram(unstable(rtc_fast, persistent))]
static mut DIAG: [u32; 12] = [0; 12];
const DIAG_MAGIC: u32 = 0xD1A6_0002;
static PREV_NOW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static NOW_AT_2: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

const SYSTIMER_CONF: *mut u32 = 0x6002_3000 as *mut u32;
const PERIP_CLK_EN0: *mut u32 = 0x600C_0018 as *mut u32;
const TIMG0_T0CONFIG: *const u32 = 0x6001_F000 as *const u32;
const TIMG0_T0ALARMLO: *const u32 = 0x6001_F010 as *const u32;

#[esp_hal::handler]
fn guard_tick() {
    use core::sync::atomic::Ordering::Relaxed;
    critical_section::with(|cs| {
        if let Some(t) = GUARD.borrow_ref_mut(cs).as_mut() {
            t.clear_interrupt();
        }
    });
    // Milliseconds since start, as the firmware's clock (SYSTIMER) tells it.
    let now = (esp_hal::time::Instant::now().duration_since_epoch().as_micros() / 1000) as u32;
    let prev = PREV_NOW.swap(now, Relaxed);
    let beat = BEAT.load(Relaxed);
    if BEAT_SEEN.swap(beat, Relaxed) != beat {
        STALE.store(0, Relaxed);
        return;
    }
    let n = STALE.fetch_add(1, Relaxed) + 1;
    if n == 2 {
        // Does the clock itself still run? This tick is a second after the
        // last one by TIMG1's count.
        let moved = now.wrapping_sub(prev) > 500;
        NOW_AT_2.store(now, Relaxed);
        // SAFETY: only this handler and the start-up code touch DIAG.
        unsafe {
            let d = &mut *core::ptr::addr_of_mut!(DIAG);
            let count = if d[0] == DIAG_MAGIC { d[1] } else { 0 };
            *d = [
                DIAG_MAGIC,
                count + 1,
                moved as u32,
                SYSTIMER_CONF.read_volatile(),
                PERIP_CLK_EN0.read_volatile(),
                TIMG0_T0CONFIG.read_volatile(),
                TIMG0_T0ALARMLO.read_volatile(),
                2,
                (!moved) as u32,
                0,
                0,
                0,
            ];
            if !moved {
                // The clock stands still: switch its clock and counter on.
                PERIP_CLK_EN0.write_volatile(PERIP_CLK_EN0.read_volatile() | (1 << 29));
                SYSTIMER_CONF.write_volatile(SYSTIMER_CONF.read_volatile() | (1 << 31) | (1 << 30));
            }
        }
        shared::GUARD_REARMS.fetch_add(1, Relaxed);
        esp_rtos::rearm_alarm();
    } else if n == 4 {
        unsafe {
            let d = &mut *core::ptr::addr_of_mut!(DIAG);
            d[7] = (now.wrapping_sub(NOW_AT_2.load(Relaxed)) > 1000) as u32;
        }
        shared::GUARD_REARMS.fetch_add(1, Relaxed);
        esp_rtos::rearm_alarm();
    } else if n >= 8 {
        esp_hal::system::software_reset();
    }
}

/// Over ~10 ms the knob and the Bluetooth link feel sluggish.
#[embassy_executor::task]
async fn lag_task() {
    let mut worst = 0u64;
    let mut since = embassy_time::Instant::now();
    loop {
        let t = embassy_time::Instant::now();
        Timer::after(Duration::from_millis(5)).await;
        worst = worst.max(t.elapsed().as_micros().saturating_sub(5000));
        BEAT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if since.elapsed() >= Duration::from_secs(10) {
            let rearms = shared::GUARD_REARMS.load(core::sync::atomic::Ordering::Relaxed);
            if rearms > 0 {
                warn!("guard: re-armed the scheduler's timer {rearms} times since start");
            }
            info!("core 0: worst task delay {} us in 10 s", worst);
            worst = 0;
            since = embassy_time::Instant::now();
        }
    }
}

#[embassy_executor::task]
async fn spe_task(stack: Stack<'static>) {
    esp_dial::meters::run_spe(stack).await
}

#[embassy_executor::task]
async fn ap_keep(mut controller: WifiController<'static>) {
    // One scan as setup mode starts (before a phone has joined: a scan
    // takes the radio off the hotspot's channel for a moment), then only
    // when the page asks.
    Timer::after(Duration::from_secs(2)).await;
    loop {
        scan_nets(&mut controller, true).await;
        shared::SCAN.wait().await;
    }
}

#[embassy_executor::task]
async fn ip_task(stack: Stack<'static>) {
    loop {
        stack.wait_config_up().await;
        if let Some(cfg) = stack.config_v4() {
            let mut ip: heapless::String<16> = heapless::String::new();
            use core::fmt::Write;
            let _ = write!(ip, "{}", cfg.address.address());
            info!("wifi: IP {ip}");
            shared::set_ip(&ip);
            // A session that ended meanwhile has set its own state; one
            // still running is up again.
            if LINK_HELD.swap(false, core::sync::atomic::Ordering::Relaxed) {
                radio::update(|s| {
                    if s.link == radio::Link::NoWifi {
                        s.link = radio::Link::Up;
                    }
                });
            }
            radio::CHANGED.signal(());
        }
        stack.wait_config_down().await;
        shared::set_ip("");
    }
}

/// Phones open several connections at once when they join; answer them all.
const HTTP_WORKERS: usize = 4;

#[embassy_executor::task(pool_size = HTTP_WORKERS)]
async fn http_task(stack: Stack<'static>, captive: bool, mem: &'static mut portal::HttpMem) {
    portal::http_task(stack, captive, mem).await
}

#[embassy_executor::task]
async fn dns_task(stack: Stack<'static>) {
    portal::dns_task(stack).await
}

#[embassy_executor::task]
async fn dhcp_task(stack: Stack<'static>) {
    portal::dhcp_task(stack).await
}

#[embassy_executor::task]
async fn radio_task(stack: Stack<'static>, st: &'static Settings, mem: &'static mut radio::flex::LinkMem) {
    // One task for whichever link is set: two tasks each kept room for
    // their whole state although only one ever runs.
    match st.backend {
        Backend::Flex => radio::flex::run(stack, st, mem).await,
        Backend::Tci => radio::tci::run(stack, st).await,
    }
}

#[embassy_executor::task]
async fn ha_task(stack: Stack<'static>, st: &'static Settings, buf: &'static mut [u8]) {
    ha::run(stack, st, buf).await
}

#[embassy_executor::task]
async fn knob_task(cw: Input<'static>, ccw: Input<'static>, lpwr: esp_hal::peripherals::LPWR<'static>) {
    hw::knob_task(cw, ccw, lpwr).await
}

#[embassy_executor::task]
async fn i2c_task(i2c: I2c<'static, Async>, int: Input<'static>, haptic: bool) {
    hw::i2c_task(i2c, int, haptic).await
}

