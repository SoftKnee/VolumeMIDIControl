#![cfg_attr(not(test), windows_subsystem = "windows")]

mod mapping;
mod osd_font;
mod startup;
mod windows_app;

fn main() {
    windows_app::run();
}
