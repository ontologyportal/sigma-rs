//! The desktop entry point; the app itself is the library's `run`, which
//! the mobile builds enter directly.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    sigmakee_desktop_lib::run()
}
