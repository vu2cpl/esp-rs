//! The shack build's home addresses, from `shack.env` at build time
//! (`build.rs`; the file is not in git, `shack.env.example` shows it).
//! Blank or 0.0.0.0 when it is missing. The site build does not use them.

include!(concat!(env!("OUT_DIR"), "/shack.rs"));
