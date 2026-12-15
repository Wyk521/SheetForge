#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod database;
#[cfg(test)]
mod engine_tests;
mod excelreader;
mod file_cache;
mod inspect;
mod inspect_similarity;
mod merge;
mod model;
mod native_ui;
#[cfg(test)]
mod performance_tests;
mod pg_import;
mod scan;
mod updater;

fn main() {
    native_ui::run().expect("无法启动 SheetForge");
}
