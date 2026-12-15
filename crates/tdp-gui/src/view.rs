//! The window's three tabs.

use crate::app::{App, Message};
use iced::Element;

pub fn view(_app: &App) -> Element<'_, Message> {
    iced::widget::text("…").into()
}
