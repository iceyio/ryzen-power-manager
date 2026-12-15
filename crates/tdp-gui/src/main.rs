//! tdp-gui: settings and monitoring window for ryzen-tdp-manager.

#[allow(dead_code)] // used from Task 10 (app.rs) on
mod prefs;

#[allow(dead_code)] // used from Task 10 (app.rs) on
mod edit;

#[allow(dead_code)] // used from Task 10 (app.rs) on
mod monitor;

#[allow(dead_code)] // used from Task 10 (app.rs) on
mod save;

#[allow(dead_code)] // used from Task 11 (view.rs) on
mod widgets;

#[derive(Debug, Clone)]
enum Message {}

fn update(_state: &mut (), _message: Message) {}

fn view(_state: &()) -> iced::Element<'_, Message> {
    iced::widget::text("Ryzen TDP Manager").into()
}

fn main() -> iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    iced::application(|| (), update, view)
        .title("Ryzen TDP Manager")
        .run()
}
