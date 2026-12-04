fn main() {
    #[cfg(feature = "legacy-ui")]
    tauri_build::build();
}
