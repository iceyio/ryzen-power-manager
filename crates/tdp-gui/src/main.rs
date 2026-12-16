//! tdp-gui: settings and monitoring window for ryzen-power-manager.

mod about;
mod actions;
mod app;
mod edit;
mod prefs;
mod save;
mod view;
mod widgets;

use app::App;

fn main() -> iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    iced::application(App::boot, App::update, view::view)
        .title("Ryzen Power Manager")
        .subscription(App::subscription)
        .theme(App::theme)
        .scale_factor(App::scale_factor)
        .exit_on_close_request(false)
        .window_size((app::WINDOW_WIDTH, app::WINDOW_HEIGHT))
        .run()
}
