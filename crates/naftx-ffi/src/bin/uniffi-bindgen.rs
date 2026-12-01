//! Generates Swift and Kotlin sources from the compiled library:
//!
//! ```text
//! cargo build -p naftx-ffi
//! cargo run -p naftx-ffi --features bindgen --bin uniffi-bindgen -- \
//!     generate --library target/debug/libnaftx_ffi.so --language kotlin --out-dir bindings
//! ```

fn main() {
    uniffi::uniffi_bindgen_main()
}
