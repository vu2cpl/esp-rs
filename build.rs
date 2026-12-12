fn main() {
    shack();
    opus();
    minimp3();
    linker_be_nice();
    check_xtensa_linker_available();
    // make sure linkall.x is the last linker script (otherwise might cause problems with flip-link)
    println!("cargo:rustc-link-arg=-Tlinkall.x");
}

#[cfg(unix)]
fn check_xtensa_linker_available() {
    println!("cargo:rerun-if-env-changed=PATH");

    let target = std::env::var("TARGET").unwrap_or_default();
    println!(
        "cargo:rerun-if-env-changed={}",
        cargo_linker_env_var(&target)
    );

    let linker = xtensa_linker(&target);

    let error = match std::process::Command::new(&linker)
        .arg("--version")
        .output()
    {
        Ok(_) => return,
        Err(error) => error,
    };

    let export_file = std::env::var("HOME")
        .map(|home| format!("{home}/export-esp.sh"))
        .unwrap_or_else(|_| "$HOME/export-esp.sh".to_string());

    panic!(
        "Xtensa linker `{linker}` was not found in PATH or could not be executed: {error}.\n\n\
         Xtensa targets on Unix require espup's environment export file to be sourced before building.\n\
         Try: `source {export_file}`\n\n\
         If the export file does not exist, run `espup install` first.\n\
         For more details, see:\n\
         https://github.com/esp-rs/espup?tab=readme-ov-file#environment-variables-setup"
    );
}

#[cfg(not(unix))]
fn check_xtensa_linker_available() {}

#[cfg(unix)]
fn xtensa_linker(target: &str) -> String {
    if let Some(linker) = cargo_configured_linker(target) {
        return linker;
    }

    target
        .strip_prefix("xtensa-")
        .and_then(|target| target.strip_suffix("-none-elf"))
        .map(|chip| format!("xtensa-{chip}-elf-gcc"))
        .unwrap_or_else(|| "xtensa-esp32-elf-gcc".to_string())
}

#[cfg(unix)]
fn cargo_configured_linker(target: &str) -> Option<String> {
    std::env::var(cargo_linker_env_var(target)).ok()
}

#[cfg(unix)]
fn cargo_linker_env_var(target: &str) -> String {
    let target = target.replace('-', "_").to_ascii_uppercase();
    format!("CARGO_TARGET_{target}_LINKER")
}

fn linker_be_nice() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        let kind = &args[1];
        let what = &args[2];

        match kind.as_str() {
            "undefined-symbol" => match what.as_str() {
                what if what.starts_with("_defmt_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `defmt` not found - make sure `defmt.x` is added as a linker script and you have included `use defmt_rtt as _;`"
                    );
                    eprintln!();
                }
                "_stack_start" => {
                    eprintln!();
                    eprintln!("💡 Is the linker script `linkall.x` missing?");
                    eprintln!();
                }
                what if what.starts_with("esp_rtos_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `esp-radio` has no scheduler enabled. Make sure you have initialized `esp-rtos` or provided an external scheduler."
                    );
                    eprintln!();
                }
                "embedded_test_linker_file_not_added_to_rustflags" => {
                    eprintln!();
                    eprintln!(
                        "💡 `embedded-test` not found - make sure `embedded-test.x` is added as a linker script for tests"
                    );
                    eprintln!();
                }
                "free"
                | "malloc"
                | "calloc"
                | "get_free_internal_heap_size"
                | "malloc_internal"
                | "realloc_internal"
                | "calloc_internal"
                | "free_internal" => {
                    eprintln!();
                    eprintln!(
                        "💡 Did you forget the `esp-alloc` dependency or didn't enable the `compat` feature on it?"
                    );
                    eprintln!();
                }
                _ => (),
            },
            // we don't have anything helpful for "missing-lib" yet
            _ => {
                std::process::exit(1);
            }
        }

        std::process::exit(0);
    }

    println!(
        "cargo:rustc-link-arg=-Wl,--error-handling-script={}",
        std::env::current_exe().unwrap().display()
    );
}

/// libopus 1.6.1 (third_party/opus, BSD), the decoder for the Flex's Opus
/// audio: fixed point, its scratch from the firmware (opus_esp.h).
/// The music player's MP3 decoder (third_party/minimp3/README.md).
fn minimp3() {
    println!("cargo:rerun-if-changed=third_party/minimp3");
    cc::Build::new()
        .compiler("xtensa-esp32s3-elf-gcc")
        .archiver("xtensa-esp32s3-elf-ar")
        .file("third_party/minimp3/minimp3_esp.c")
        .flag("-mlongcalls")
        .flag("-ffunction-sections")
        .flag("-fdata-sections")
        .flag("-w")
        .opt_level(2)
        .compile("minimp3");
}

fn opus() {
    let dir = std::path::Path::new("third_party/opus");
    println!("cargo:rerun-if-changed=third_party/opus");
    let list = |mk: &str, var: &str| -> Vec<String> {
        let text = std::fs::read_to_string(dir.join(mk)).unwrap();
        let mut out = Vec::new();
        let mut on = false;
        for l in text.lines() {
            let t = l.trim();
            if t.starts_with(&format!("{var} =")) {
                on = true;
                continue;
            }
            if on {
                let f = t.trim_end_matches('\\').trim();
                if !f.is_empty() {
                    out.push(f.to_string());
                }
                if !t.ends_with('\\') {
                    break;
                }
            }
        }
        out
    };
    let mut files = list("celt_sources.mk", "CELT_SOURCES");
    files.extend(list("silk_sources.mk", "SILK_SOURCES"));
    files.extend(list("silk_sources.mk", "SILK_SOURCES_FIXED"));
    files.extend(list("opus_sources.mk", "OPUS_SOURCES"));
    let mut b = cc::Build::new();
    b.compiler("xtensa-esp32s3-elf-gcc")
        .archiver("xtensa-esp32s3-elf-ar")
        .include(dir.join("include"))
        .include(dir.join("celt"))
        .include(dir.join("silk"))
        .include(dir.join("silk/fixed"))
        .include(dir.join("src"))
        .define("OPUS_BUILD", None)
        .define("FIXED_POINT", None)
        .define("DISABLE_FLOAT_API", None)
        .define("NONTHREADSAFE_PSEUDOSTACK", None)
        .define("GLOBAL_STACK_SIZE", "48000")
        .flag("-include")
        .flag(dir.join("opus_esp.h").to_str().unwrap())
        .flag("-mlongcalls")
        .flag("-ffunction-sections")
        .flag("-fdata-sections")
        .flag("-w")
        .opt_level(2);
    for f in files {
        b.file(dir.join(f));
    }
    b.compile("opus");
}

/// The shack build's home addresses come from `shack.env` (not in git; see
/// `shack.env.example`), so the public source carries none. Missing file or
/// key: blank, and the shack build then behaves like a blank setting.
fn shack() {
    println!("cargo:rerun-if-changed=shack.env");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_SITE");
    // The site build never carries the shack's values.
    let site = std::env::var("CARGO_FEATURE_SITE").is_ok();
    let text = if site { String::new() } else { std::fs::read_to_string("shack.env").unwrap_or_default() };
    let get = |k: &str| {
        text.lines()
            .filter_map(|l| l.split_once('='))
            .find(|(a, _)| a.trim() == k)
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default()
    };
    let ip = |v: &str| -> [u8; 4] {
        let o: Vec<u8> = v.split('.').filter_map(|x| x.parse().ok()).collect();
        if o.len() == 4 { [o[0], o[1], o[2], o[3]] } else { [0; 4] }
    };
    if text.is_empty() && !site {
        println!("cargo:warning=shack.env missing: the shack build has no home addresses (copy shack.env.example)");
    }
    let (sink, sink_port) = get("DRY_SINK").split_once(':').map(|(a, b)| (a.to_string(), b.parse::<u16>().unwrap_or(9999))).unwrap_or_default();
    let out = format!(
        "pub const UBERSDR: &str = {:?};\npub const OWRX: &str = {:?};\npub const METERS: [u8; 4] = {:?};\npub const DRY_SINK: ([u8; 4], u16) = ({:?}, {});\npub const LOCATOR: &str = {:?};\npub const CALLSIGN: &str = {:?};\npub const WG_ENDPOINT: &str = {:?};\npub const SL_RADIO: &str = {:?};\n",
        get("UBERSDR"),
        get("OWRX"),
        ip(&get("METERS")),
        ip(&sink),
        sink_port,
        get("LOCATOR"),
        get("CALLSIGN"),
        get("WG_ENDPOINT"),
        get("SL_RADIO"),
    );
    let dir = std::env::var("OUT_DIR").unwrap();
    std::fs::write(format!("{dir}/shack.rs"), out).unwrap();
    // The HA page list: the shack's own (not in git) or the example.
    println!("cargo:rerun-if-changed=ha_pages.local.j2");
    println!("cargo:rerun-if-changed=src/ha_pages.example.j2");
    let local = std::path::Path::new("ha_pages.local.j2");
    let src = if !site && local.exists() { local } else { std::path::Path::new("src/ha_pages.example.j2") };
    std::fs::copy(src, format!("{dir}/ha_pages.j2")).unwrap();
}
