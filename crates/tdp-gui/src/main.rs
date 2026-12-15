//! tdp-gui: settings and monitoring window for ryzen-tdp-manager.

#[allow(dead_code)] // used from Task 11 (view.rs) on
mod app;
#[allow(dead_code)] // used from Task 11 (view.rs) on
mod edit;
#[allow(dead_code)] // used from Task 11 (view.rs) on
mod monitor;
mod prefs;
mod save;
mod view;
#[allow(dead_code)] // used from Task 11 (view.rs) on
mod widgets;

use app::App;

fn main() -> iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    iced::application(App::boot, App::update, view::view)
        .title("Ryzen TDP Manager")
        .subscription(App::subscription)
        .theme(App::theme)
        .exit_on_close_request(false)
        .window_size((920.0, 760.0))
        .run()
}
